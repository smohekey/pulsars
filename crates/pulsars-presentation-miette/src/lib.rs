//! Owned, language-neutral miette presentation for Pulsars diagnostics.
//!
//! This crate translates immutable compiler artifacts into [`miette::Diagnostic`]
//! values. It deliberately does not select a renderer or construct a
//! [`miette::Report`], leaving terminal policy to the compiler application.

use std::{error::Error, fmt, marker::PhantomData, ops::Range, sync::Arc};

use miette::{Diagnostic, LabeledSpan, MietteDiagnostic, NamedSource, Severity, SourceCode};
use pulsars_hir::{
	DiagnosticKind, DiagnosticVocabulary, HirFieldId, PatternExpectation, SchemaFingerprint,
};
use pulsars_syntax::{
	SourceLocations, SyntaxAnchor, SyntaxInsertion, SyntaxRoleId, SyntaxSchemaMismatch,
};
use thiserror::Error;

/// Starts an owned diagnostic presentation.
#[must_use]
pub fn presentation(message: impl Into<String>) -> Presentation {
	Presentation::new(message)
}

/// Starts a source label anchored to a logical syntax occurrence.
#[must_use]
pub fn label(anchor: SyntaxAnchor, message: impl Into<String>) -> AnchoredLabel {
	AnchoredLabel::new(anchor, message)
}

/// A logical source label awaiting resolution through current source locations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AnchoredLabel {
	location: LabelLocation,
	message: String,
	primary: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum LabelLocation {
	Anchor(SyntaxAnchor),
	Resolved(Range<usize>),
}

impl AnchoredLabel {
	/// Constructs a secondary label.
	#[must_use]
	pub fn new(anchor: SyntaxAnchor, message: impl Into<String>) -> Self {
		Self {
			location: LabelLocation::Anchor(anchor),
			message: message.into(),
			primary: false,
		}
	}

	/// Replaces the text attached to this source label.
	#[must_use]
	pub fn message(mut self, message: impl Into<String>) -> Self {
		self.message = message.into();
		self
	}

	/// Marks this label as primary.
	#[must_use]
	pub const fn primary(mut self) -> Self {
		self.primary = true;
		self
	}
}

/// Builder for one owned miette diagnostic.
#[derive(Clone, Debug)]
pub struct Presentation {
	diagnostic: MietteDiagnostic,
	labels: Vec<AnchoredLabel>,
}

impl Presentation {
	/// Constructs a presentation with an end-user-facing message.
	#[must_use]
	pub fn new(message: impl Into<String>) -> Self {
		Self {
			diagnostic: MietteDiagnostic::new(message),
			labels: Vec::new(),
		}
	}

	/// Replaces the main diagnostic message.
	#[must_use]
	pub fn message(mut self, message: impl Into<String>) -> Self {
		self.diagnostic.message = message.into();
		self
	}

	/// Adds a stable application-defined diagnostic code.
	#[must_use]
	pub fn code(mut self, code: impl Into<String>) -> Self {
		self.diagnostic.code = Some(code.into());
		self
	}

	/// Selects the miette severity.
	#[must_use]
	pub const fn severity(mut self, severity: Severity) -> Self {
		self.diagnostic.severity = Some(severity);
		self
	}

	/// Adds end-user guidance.
	#[must_use]
	pub fn help(mut self, help: impl Into<String>) -> Self {
		self.diagnostic.help = Some(help.into());
		self
	}

	/// Adds a documentation URL.
	#[must_use]
	pub fn url(mut self, url: impl Into<String>) -> Self {
		self.diagnostic.url = Some(url.into());
		self
	}

	/// Adds a logical source label.
	#[must_use]
	pub fn label(mut self, label: AnchoredLabel) -> Self {
		self.labels.push(label);
		self
	}

	/// Adds a primary logical source label.
	#[must_use]
	pub fn primary(self, anchor: SyntaxAnchor, message: impl Into<String>) -> Self {
		self.label(label(anchor, message).primary())
	}

	/// Resolves all available labels and owns the resulting source snapshot.
	pub fn finish<SourceId>(
		mut self,
		context: &PresentationContext<SourceId>,
	) -> Result<PresentedDiagnostic, PresentationError> {
		let mut labels = Vec::new();
		for anchored in self.labels {
			let range = match anchored.location {
				LabelLocation::Anchor(anchor) => {
					let Some(location) = context
						.locations
						.resolve(context.locations.schema(), &anchor)?
					else {
						continue;
					};
					location.range()
				}
				LabelLocation::Resolved(range) => range,
			};
			labels.push(labeled_span(range, anchored.message, anchored.primary));
		}
		if !labels.is_empty() {
			self.diagnostic.labels = Some(labels);
		}
		Ok(PresentedDiagnostic {
			diagnostic: self.diagnostic,
			source: Arc::clone(&context.source),
		})
	}
}

/// Reusable owned source and current logical source-location snapshot.
pub struct PresentationContext<SourceId> {
	source: Arc<NamedSource<Arc<str>>>,
	locations: SourceLocations<SourceId>,
}

impl<SourceId> PresentationContext<SourceId> {
	/// Constructs a context for one named source revision.
	#[must_use]
	pub fn new(
		name: impl Into<String>,
		source: impl Into<Arc<str>>,
		locations: SourceLocations<SourceId>,
	) -> Self {
		let name = name.into();
		Self {
			source: Arc::new(NamedSource::new(&name, source.into())),
			locations,
		}
	}

	/// Current logical source locations used by presentation.
	#[must_use]
	pub const fn locations(&self) -> &SourceLocations<SourceId> {
		&self.locations
	}

	fn insertion(
		&self,
		insertion: &SyntaxInsertion,
	) -> Result<Option<Range<usize>>, SyntaxSchemaMismatch> {
		Ok(
			self
				.locations
				.resolve_insertion(self.locations.schema(), insertion)?
				.map(|location| location.range()),
		)
	}
}

/// Fully owned diagnostic suitable for a miette report or handler.
#[derive(Debug)]
pub struct PresentedDiagnostic {
	diagnostic: MietteDiagnostic,
	source: Arc<NamedSource<Arc<str>>>,
}

impl fmt::Display for PresentedDiagnostic {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		self.diagnostic.fmt(formatter)
	}
}

impl Error for PresentedDiagnostic {
	fn source(&self) -> Option<&(dyn Error + 'static)> {
		self.diagnostic.source()
	}
}

impl Diagnostic for PresentedDiagnostic {
	fn code<'a>(&'a self) -> Option<Box<dyn fmt::Display + 'a>> {
		self.diagnostic.code()
	}

	fn severity(&self) -> Option<Severity> {
		self.diagnostic.severity()
	}

	fn help<'a>(&'a self) -> Option<Box<dyn fmt::Display + 'a>> {
		self.diagnostic.help()
	}

	fn url<'a>(&'a self) -> Option<Box<dyn fmt::Display + 'a>> {
		self.diagnostic.url()
	}

	fn source_code(&self) -> Option<&dyn SourceCode> {
		Some(self.source.as_ref())
	}

	fn labels(&self) -> Option<Box<dyn Iterator<Item = LabeledSpan> + '_>> {
		self.diagnostic.labels()
	}
}

/// Presenter for generated HIR lowering diagnostics using vocabulary `V`.
pub struct HirPresenter<V>(PhantomData<fn() -> V>);

impl<V> HirPresenter<V>
where
	V: DiagnosticVocabulary,
{
	fn validate_context<SourceId>(
		context: &PresentationContext<SourceId>,
	) -> Result<(), PresentationError> {
		if context.locations.schema() != V::syntax_schema() {
			return Err(PresentationError::SyntaxSchema(SyntaxSchemaMismatch {
				expected: V::syntax_schema(),
				actual: context.locations.schema(),
			}));
		}
		Ok(())
	}

	/// Presents every diagnostic after validating both generated schemas once.
	pub fn present_all<SourceId>(
		diagnostics: &pulsars_hir::Diagnostics,
		context: &PresentationContext<SourceId>,
	) -> Result<Vec<PresentedDiagnostic>, PresentationError> {
		if diagnostics.hir_schema() != V::hir_schema() {
			return Err(PresentationError::HirSchemaMismatch {
				expected: V::hir_schema(),
				actual: diagnostics.hir_schema(),
			});
		}
		if diagnostics.syntax_schema() != V::syntax_schema() {
			return Err(PresentationError::SyntaxSchema(SyntaxSchemaMismatch {
				expected: V::syntax_schema(),
				actual: diagnostics.syntax_schema(),
			}));
		}
		Self::validate_context(context)?;

		diagnostics
			.iter()
			.map(|diagnostic| Self::present_validated(diagnostic, context))
			.collect()
	}

	fn present_validated<SourceId>(
		diagnostic: &pulsars_hir::Diagnostic,
		context: &PresentationContext<SourceId>,
	) -> Result<PresentedDiagnostic, PresentationError> {
		if matches!(diagnostic.kind(), DiagnosticKind::StaleSyntax) {
			return Err(PresentationError::StaleSyntax);
		}
		validate_anchor_roles::<V>(diagnostic.anchor())?;

		let presentation = match diagnostic.kind() {
			DiagnosticKind::StaleSyntax => unreachable!("handled above"),
			DiagnosticKind::MissingRole { role } => {
				validate_syntax_role::<V>(*role)?;
				let field = diagnostic
					.path()
					.last()
					.ok_or(PresentationError::MissingDiagnosticPath)?
					.field;
				let expected = V::field_target(field).ok_or(PresentationError::UnknownHirField(field))?;
				let message = format!("expected {}", expected.with_article());
				let mut built = presentation(message.clone()).severity(Severity::Error);
				if let Some(label) =
					optional_insertion_label(context, diagnostic.anchor(), *role, 0, message)?
				{
					built = built.label(label);
				}
				built
			}
			DiagnosticKind::DependentNoMatch { target } => {
				let expected = V::target(*target).ok_or(PresentationError::UnknownHirTarget(*target))?;
				let message = format!("expected {}", expected.with_article());
				presentation(message.clone())
					.severity(Severity::Error)
					.primary(diagnostic.anchor().clone(), message)
			}
			DiagnosticKind::PatternMismatch {
				role,
				pattern_index,
				source_index,
			} => {
				validate_syntax_role::<V>(*role)?;
				let expected = V::pattern_expectation(diagnostic.target(), *pattern_index).ok_or(
					PresentationError::UnknownPatternPosition {
						target: diagnostic.target(),
						index: *pattern_index,
					},
				)?;
				let message = expectation_message(expected);
				let anchor = diagnostic.anchor().child(*role, *source_index);
				let ordinary = context
					.locations
					.resolve(context.locations.schema(), &anchor)?;
				let mut built = presentation(message.clone()).severity(Severity::Error);
				if ordinary.is_some() {
					built = built.primary(anchor, message);
				} else if let Some(label) =
					optional_insertion_label(context, diagnostic.anchor(), *role, *source_index, message)?
				{
					built = built.label(label);
				}
				built
			}
		};
		presentation.finish(context)
	}
}

fn validate_syntax_role<V: DiagnosticVocabulary>(
	role: SyntaxRoleId,
) -> Result<(), PresentationError> {
	if V::syntax_role(role).is_none() {
		return Err(PresentationError::UnknownSyntaxRole(role));
	}
	Ok(())
}

fn validate_anchor_roles<V: DiagnosticVocabulary>(
	anchor: &SyntaxAnchor,
) -> Result<(), PresentationError> {
	for step in anchor.steps() {
		validate_syntax_role::<V>(step.role)?;
	}
	Ok(())
}

fn expectation_message(expectation: PatternExpectation) -> String {
	match expectation {
		PatternExpectation::Exact(spelling) => format!("expected `{spelling}`"),
		PatternExpectation::Capture(noun) => format!("expected {}", noun.with_article()),
		PatternExpectation::End => "unexpected trailing input".to_owned(),
	}
}

fn optional_insertion_label<SourceId>(
	context: &PresentationContext<SourceId>,
	owner: &SyntaxAnchor,
	role: SyntaxRoleId,
	index: u32,
	message: String,
) -> Result<Option<AnchoredLabel>, PresentationError> {
	let insertion = SyntaxInsertion::new(owner.clone(), role, index);
	let Some(range) = context.insertion(&insertion)? else {
		return Ok(None);
	};
	Ok(Some(AnchoredLabel {
		location: LabelLocation::Resolved(range),
		message,
		primary: true,
	}))
}

fn labeled_span(range: Range<usize>, message: String, primary: bool) -> LabeledSpan {
	if primary {
		LabeledSpan::new_primary_with_span(Some(message), range)
	} else {
		LabeledSpan::new_with_span(Some(message), range)
	}
}

/// Presentation failed because generated metadata and runtime artifacts disagree.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum PresentationError {
	/// The lowering diagnostic came from a stale editor handle and should be retried.
	#[error("syntax changed while lowering; retry with the current syntax snapshot")]
	StaleSyntax,
	/// The diagnostic artifact and generated vocabulary use different HIR schemas.
	#[error("HIR schema mismatch: expected {expected:?}, got {actual:?}")]
	HirSchemaMismatch {
		/// Generated vocabulary schema.
		expected: SchemaFingerprint,
		/// Diagnostic artifact schema.
		actual: SchemaFingerprint,
	},
	/// The diagnostic omitted the field path needed to name its expected target.
	#[error("lowering diagnostic has no field path")]
	MissingDiagnosticPath,
	/// A generated HIR target ID was not present in the vocabulary.
	#[error("unknown HIR target id {0:?}")]
	UnknownHirTarget(pulsars_hir::HirTargetId),
	/// A generated HIR field ID was not present in the vocabulary.
	#[error("unknown HIR field id {0:?}")]
	UnknownHirField(HirFieldId),
	/// A generated syntax role ID was not present in the vocabulary.
	#[error("unknown syntax role id {0:?}")]
	UnknownSyntaxRole(SyntaxRoleId),
	/// A pattern index was not present in generated recognition metadata.
	#[error("unknown pattern position {index} for HIR target {target:?}")]
	UnknownPatternPosition {
		/// Target being recognized.
		target: pulsars_hir::HirTargetId,
		/// Pattern position.
		index: u32,
	},
	/// The source-location snapshot belongs to another syntax schema.
	#[error(transparent)]
	SyntaxSchema(#[from] SyntaxSchemaMismatch),
}

#[cfg(test)]
mod tests {
	use super::*;
	use pulsars_hir::{Article, HirStep, HirTargetId, Noun};
	use pulsars_syntax::{SyntaxSchemaFingerprint, SyntaxStep};

	struct FixtureVocabulary;

	impl DiagnosticVocabulary for FixtureVocabulary {
		fn hir_schema() -> SchemaFingerprint {
			SchemaFingerprint::new([2; 32])
		}

		fn syntax_schema() -> SyntaxSchemaFingerprint {
			SyntaxSchemaFingerprint::new([1; 32])
		}

		fn target(target: HirTargetId) -> Option<Noun> {
			(target == HirTargetId::new(0)).then_some(Noun::new("value", Article::A))
		}

		fn field_target(field: HirFieldId) -> Option<Noun> {
			(field == HirFieldId::new(0)).then_some(Noun::new("value", Article::A))
		}

		fn syntax_role(role: SyntaxRoleId) -> Option<&'static str> {
			(role == SyntaxRoleId::new(0)).then_some("value")
		}

		fn pattern_expectation(target: HirTargetId, pattern_index: u32) -> Option<PatternExpectation> {
			(target == HirTargetId::new(0) && pattern_index == 0).then_some(PatternExpectation::End)
		}
	}

	fn fixture_context(schema: SyntaxSchemaFingerprint) -> PresentationContext<&'static str> {
		let locations = SourceLocations::from_entries(schema, "source", [(SyntaxAnchor::root(), 0..3)]);
		PresentationContext::new("fixture.lang", Arc::<str>::from("abc"), locations)
	}

	#[test]
	fn generic_presentations_are_owned_and_omit_unresolved_labels() {
		let schema = SyntaxSchemaFingerprint::new([1; 32]);
		let present = SyntaxAnchor::root();
		let missing = SyntaxAnchor::from_steps([SyntaxStep::new(SyntaxRoleId::new(9), 0)]);
		let locations = SourceLocations::from_entries(schema, "source", [(present.clone(), 0..3)]);
		let context = PresentationContext::new("fixture.lang", Arc::<str>::from("abc"), locations);
		let diagnostic = presentation("bad input")
			.code("fixture::bad-input")
			.help("replace it")
			.primary(present, "this input")
			.label(label(missing, "not present"))
			.finish(&context)
			.unwrap();

		assert_eq!(diagnostic.to_string(), "bad input");
		assert_eq!(
			Diagnostic::code(&diagnostic).unwrap().to_string(),
			"fixture::bad-input"
		);
		let labels = Diagnostic::labels(&diagnostic).unwrap().collect::<Vec<_>>();
		assert_eq!(labels.len(), 1);
		assert_eq!(labels[0].offset(), 0);
		assert_eq!(labels[0].len(), 3);
		assert!(labels[0].primary());
	}

	#[test]
	fn hir_presentation_requires_matching_artifact_and_context_schemas() {
		let diagnostic = pulsars_hir::Diagnostic::new(
			HirTargetId::new(0),
			Vec::<HirStep>::new(),
			SyntaxAnchor::root(),
			DiagnosticKind::DependentNoMatch {
				target: HirTargetId::new(0),
			},
		);
		let matching = pulsars_hir::Diagnostics::from_entries(
			FixtureVocabulary::hir_schema(),
			FixtureVocabulary::syntax_schema(),
			[diagnostic.clone()],
		);
		let context = fixture_context(SyntaxSchemaFingerprint::new([9; 32]));

		assert!(matches!(
			HirPresenter::<FixtureVocabulary>::present_all(&matching, &context),
			Err(PresentationError::SyntaxSchema(SyntaxSchemaMismatch { expected, actual }))
				if expected == FixtureVocabulary::syntax_schema()
					&& actual == SyntaxSchemaFingerprint::new([9; 32])
		));

		let wrong_hir = pulsars_hir::Diagnostics::from_entries(
			SchemaFingerprint::new([9; 32]),
			FixtureVocabulary::syntax_schema(),
			[diagnostic.clone()],
		);
		let context = fixture_context(FixtureVocabulary::syntax_schema());
		assert!(matches!(
			HirPresenter::<FixtureVocabulary>::present_all(&wrong_hir, &context),
			Err(PresentationError::HirSchemaMismatch { expected, actual })
				if expected == FixtureVocabulary::hir_schema()
					&& actual == SchemaFingerprint::new([9; 32])
		));

		let wrong_syntax = pulsars_hir::Diagnostics::from_entries(
			FixtureVocabulary::hir_schema(),
			SyntaxSchemaFingerprint::new([9; 32]),
			[diagnostic],
		);
		assert!(matches!(
			HirPresenter::<FixtureVocabulary>::present_all(&wrong_syntax, &context),
			Err(PresentationError::SyntaxSchema(SyntaxSchemaMismatch { expected, actual }))
				if expected == FixtureVocabulary::syntax_schema()
					&& actual == SyntaxSchemaFingerprint::new([9; 32])
		));
	}

	#[test]
	fn hir_presentation_rejects_unknown_explicit_syntax_roles() {
		let unknown = SyntaxRoleId::new(9);
		let context = fixture_context(FixtureVocabulary::syntax_schema());
		for kind in [
			DiagnosticKind::MissingRole { role: unknown },
			DiagnosticKind::PatternMismatch {
				role: unknown,
				pattern_index: 0,
				source_index: 0,
			},
		] {
			let diagnostic = pulsars_hir::Diagnostic::new(
				HirTargetId::new(0),
				[HirStep::new(HirFieldId::new(0), 0)],
				SyntaxAnchor::root(),
				kind,
			);
			let diagnostics = pulsars_hir::Diagnostics::from_entries(
				FixtureVocabulary::hir_schema(),
				FixtureVocabulary::syntax_schema(),
				[diagnostic],
			);
			assert!(matches!(
				HirPresenter::<FixtureVocabulary>::present_all(&diagnostics, &context),
				Err(PresentationError::UnknownSyntaxRole(role)) if role == unknown
			));
		}
	}

	#[test]
	fn hir_presentation_rejects_unknown_roles_in_diagnostic_anchors() {
		let unknown = SyntaxRoleId::new(9);
		let diagnostic = pulsars_hir::Diagnostic::new(
			HirTargetId::new(0),
			Vec::<HirStep>::new(),
			SyntaxAnchor::root().child(unknown, 0),
			DiagnosticKind::DependentNoMatch {
				target: HirTargetId::new(0),
			},
		);
		let diagnostics = pulsars_hir::Diagnostics::from_entries(
			FixtureVocabulary::hir_schema(),
			FixtureVocabulary::syntax_schema(),
			[diagnostic],
		);
		let context = fixture_context(FixtureVocabulary::syntax_schema());

		assert!(matches!(
			HirPresenter::<FixtureVocabulary>::present_all(&diagnostics, &context),
			Err(PresentationError::UnknownSyntaxRole(role)) if role == unknown
		));
	}
}
