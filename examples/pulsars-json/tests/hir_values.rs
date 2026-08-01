mod hir {
	use pulsars_json::ast as syntax;

	include!("generated/json_hir.rs");
}

use hir::{
	CapturedValues, Document, ErrorDocument, HirField, HirTarget, Key, Member, Object,
	RecoveredValue, ReservedArray, UnknownDocument, UnknownValue, Value, ValueVariant, HIR_NAME,
	HIR_SCHEMA,
};
use pulsars_hir::{DiagnosticKind, HirStep, Origin, SyntheticReason};
use pulsars_json::{
	ast::{self, SyntaxRole},
	SYNTAX_SCHEMA_FINGERPRINT,
};
use pulsars_presentation_miette::{HirPresenter, PresentationContext};
use pulsars_syntax::{Cursor, SyntaxAnchor};

fn object_with_key(key: &str) -> Object {
	lower_object(&format!(r#"{{"{key}": {{}}}}"#))
}

fn lower_object(source: &str) -> Object {
	let root = ast::parse(source);
	let (lowered, diagnostics) = hir::lower(&root);
	assert!(diagnostics.is_empty());
	let Document::Object(object) = lowered.into_value() else {
		panic!("expected object HIR");
	};
	object
}

fn key_text(key: &Key) -> String {
	Cursor::root(key.syntax().clone().into()).text()
}

fn rebuilt_object(key: Key) -> Object {
	let nested = Object::build(|object| object);
	let value = Value::object(nested);
	let member = Member::build(|member| member.value(value).key(key));
	Object::build(|object| object.members([member]))
}

#[test]
fn generated_values_have_the_intended_public_api() {
	let lowered = object_with_key("answer");
	let object = rebuilt_object(lowered.members()[0].key().clone());
	let root = Document::object(object.clone());
	let _: &hir::HirRoot = &root;

	assert_eq!(HIR_NAME, "json-fixture");
	assert_ne!(HIR_SCHEMA.as_bytes(), &[0; 32]);
	assert_eq!(HirTarget::Object.name(), "object");
	assert_eq!(HirTarget::Object.id(), pulsars_hir::HirTargetId::new(5));
	assert_eq!(HirField::MemberValue.name(), "value");
	assert_eq!(HirField::MemberValue.id(), pulsars_hir::HirFieldId::new(2));
	assert_eq!(HirField::MemberValue.owner(), HirTarget::Member);
	let error_document = ErrorDocument::new();
	assert_eq!(
		Document::error_document(error_document),
		Document::ErrorDocument(ErrorDocument)
	);
	assert_ne!(
		root.content_id(),
		Document::error_document(error_document).content_id()
	);
	assert_eq!(
		error_document.content_id(),
		ErrorDocument::new().content_id()
	);
	assert_eq!(
		Document::unknown_document(UnknownDocument::new()),
		Document::UnknownDocument(UnknownDocument)
	);
	assert_eq!(
		UnknownDocument::new().content_id(),
		UnknownDocument::new().content_id()
	);
	let reserved = ReservedArray::build(|reserved| reserved.object(object.clone()));
	assert_eq!(reserved.object(), &object);
	assert_eq!(reserved.content_id(), reserved.content_id());
	let unknown = Value::unknown_value(UnknownValue::new());
	assert!(matches!(
		unknown.variant(),
		ValueVariant::UnknownValue(value)
			if value.content_id() == UnknownValue::new().content_id()
	));
	let captured = CapturedValues::build(|captured| captured.values([unknown.clone()]));
	assert_eq!(captured.values(), [unknown]);
	assert_eq!(captured.content_id(), captured.content_id());
	let recovered_api = |value: &RecoveredValue| {
		let _syntax = value.syntax();
		let _content = value.content_id();
	};
	let _ = recovered_api;

	let member = &object.members()[0];
	assert_eq!(key_text(member.key()), r#""answer""#);
	assert_eq!(member.key().content_id(), member.key().clone().content_id());
	match member.value().variant() {
		ValueVariant::Object(nested) => assert!(nested.members().is_empty()),
		ValueVariant::UnknownValue(value) => {
			assert_eq!(value, &UnknownValue::new());
			panic!("explicitly constructed object became an unknown value");
		}
		ValueVariant::RecoveredValue(_) => {
			panic!("explicitly constructed object became a recovered syntax value");
		}
	}
}

#[test]
fn content_ids_follow_semantic_values_not_allocations() {
	let first = object_with_key("answer");
	let same = object_with_key("answer");
	let formatted = lower_object(r#"{ "answer" : {} }"#);
	let changed = object_with_key("different");

	assert_eq!(first.content_id(), same.content_id());
	assert_eq!(first.content_id(), formatted.content_id());
	assert_ne!(first.content_id(), changed.content_id());
	assert_eq!(
		first.members()[0].content_id(),
		same.members()[0].content_id()
	);
	assert_eq!(
		first.members()[0].value().content_id(),
		same.members()[0].value().content_id()
	);
}

#[test]
fn generated_hir_paths_resolve_back_through_generated_syntax_anchors() {
	let root = ast::parse(r#"{"answer": 42}"#);
	let locations = ast::source_locations(&root, "fixture.json");
	let (lowered, diagnostics) = hir::lower(&root);
	let member_anchor = SyntaxAnchor::root().child(SyntaxRole::ObjectMembers.id(), 0);
	let key_anchor = member_anchor.clone().child(SyntaxRole::MemberKey.id(), 0);

	assert!(diagnostics.is_empty());
	assert_eq!(lowered.origins().hir_schema(), HIR_SCHEMA);
	assert_eq!(lowered.origins().syntax_schema(), SYNTAX_SCHEMA_FINGERPRINT);
	assert!(matches!(lowered.value(), Document::Object(_)));
	let origin = lowered.origins().origin(&[
		HirStep::new(HirField::ObjectMembers.id(), 0),
		HirStep::new(HirField::MemberKey.id(), 0),
	]);
	assert_eq!(origin, &Origin::direct(key_anchor.clone()));
	assert_eq!(
		locations
			.resolve(lowered.origins().syntax_schema(), &key_anchor)
			.unwrap()
			.unwrap()
			.range(),
		1..9
	);
}

#[test]
fn generated_lowering_uses_fallback_without_diagnosing() {
	let root = ast::parse(r#"{"nested": {}, "scalar": 42}"#);
	let (lowered, diagnostics) = hir::lower(&root);

	assert!(diagnostics.is_empty());
	let Document::Object(object) = lowered.value() else {
		panic!("valid input recovered to an error document");
	};
	assert_eq!(object.members().len(), 2);
	assert!(matches!(
		object.members()[0].value().variant(),
		ValueVariant::Object(_)
	));
	assert!(matches!(
		object.members()[1].value().variant(),
		ValueVariant::UnknownValue(_)
	));

	let scalar_value = [
		HirStep::new(HirField::ObjectMembers.id(), 1),
		HirStep::new(HirField::MemberValue.id(), 0),
	];
	assert!(matches!(
		lowered.origins().origin(&scalar_value),
		Origin::Synthetic { anchors, reason: SyntheticReason::Generated }
			if anchors.as_ref()
				== [SyntaxAnchor::root()
					.child(SyntaxRole::ObjectMembers.id(), 1)
					.child(SyntaxRole::MemberValue.id(), 0)]
	));
}

#[test]
fn generated_lowering_recovers_committed_structural_failure() {
	let root = ast::parse(r#"{"answer":}"#);
	let (lowered, diagnostics) = hir::lower(&root);

	assert!(matches!(lowered.value(), Document::ErrorDocument(_)));
	assert!(matches!(
		lowered.origins().origin(&[]),
		Origin::Synthetic { anchors, reason: SyntheticReason::Recovered }
			if anchors.as_ref() == [SyntaxAnchor::root()]
	));
	assert_eq!(diagnostics.len(), 1);
	let diagnostic = diagnostics.iter().next().unwrap();
	assert_eq!(diagnostic.target(), HirTarget::Member.id());
	assert_eq!(
		diagnostic.path(),
		[
			HirStep::new(HirField::ObjectMembers.id(), 0),
			HirStep::new(HirField::MemberValue.id(), 0),
		]
	);
	assert_eq!(
		diagnostic.anchor(),
		&SyntaxAnchor::root().child(SyntaxRole::ObjectMembers.id(), 0)
	);
	assert!(matches!(
		diagnostic.kind(),
		DiagnosticKind::MissingRole { role }
			if *role == SyntaxRole::MemberValue.id()
	));
}

#[test]
fn generated_vocabulary_presents_missing_roles_for_end_users() {
	let source = r#"{"answer":}"#;
	let root = ast::parse(source);
	let locations = ast::source_locations(&root, "fixture.json");
	let (_lowered, diagnostics) = hir::lower(&root);
	let context = PresentationContext::new("fixture.json", source, locations);
	let presented = HirPresenter::<hir::Vocabulary>::present_all(&diagnostics, &context)
		.unwrap()
		.pop()
		.unwrap();

	assert_eq!(presented.to_string(), "expected a value");
	let labels = miette::Diagnostic::labels(&presented)
		.unwrap()
		.collect::<Vec<_>>();
	assert_eq!(labels.len(), 1);
	assert_eq!(labels[0].offset(), 10);
	assert_eq!(labels[0].len(), 0);
	assert!(labels[0].primary());
}

#[test]
fn generated_vocabulary_uses_capture_articles_at_pattern_insertions() {
	let source = "[null]";
	let root = ast::parse(source);
	let locations = ast::source_locations(&root, "fixture.json");
	let (_lowered, diagnostics) = hir::lower(&root);
	let context = PresentationContext::new("fixture.json", source, locations);
	let presented = HirPresenter::<hir::Vocabulary>::present_all(&diagnostics, &context)
		.unwrap()
		.pop()
		.unwrap();

	assert_eq!(presented.to_string(), "expected an object");
	let labels = miette::Diagnostic::labels(&presented)
		.unwrap()
		.collect::<Vec<_>>();
	assert_eq!(labels.len(), 1);
	assert_eq!(labels[0].offset(), 5);
	assert_eq!(labels[0].len(), 0);
}

#[test]
fn ordered_recognition_falls_through_before_commit() {
	let root = ast::parse(r#"[42, {}]"#);
	let (lowered, diagnostics) = hir::lower(&root);

	assert!(diagnostics.is_empty());
	assert!(matches!(lowered.value(), Document::UnknownDocument(_)));
	assert!(matches!(
		lowered.origins().origin(&[]),
		Origin::Synthetic { anchors, reason: SyntheticReason::Generated }
			if anchors.as_ref() == [SyntaxAnchor::root()]
	));
}

#[test]
fn ordered_recognition_lowers_typed_captures_with_their_source_anchor() {
	let root = ast::parse(r#"[null, {"answer": 42}]"#);
	let (lowered, diagnostics) = hir::lower(&root);

	assert!(diagnostics.is_empty());
	let Document::ReservedArray(reserved) = lowered.value() else {
		panic!("reserved array did not win ordered recognition");
	};
	assert_eq!(reserved.object().members().len(), 1);
	assert_eq!(
		key_text(reserved.object().members()[0].key()),
		r#""answer""#
	);
	assert_eq!(
		lowered
			.origins()
			.origin(&[HirStep::new(HirField::ReservedArrayObject.id(), 0)]),
		&Origin::direct(SyntaxAnchor::root().child(SyntaxRole::ArrayElements.id(), 1))
	);
}

#[test]
fn same_type_repeated_capture_lowers_the_typed_suffix() {
	let root = ast::parse(r#"[true, {"answer": 42}]"#);
	let (lowered, diagnostics) = hir::lower(&root);

	assert!(diagnostics.is_empty());
	let Document::CapturedValues(captured) = lowered.value() else {
		panic!("same-type repeated capture did not win ordered recognition");
	};
	assert_eq!(captured.values().len(), 1);
	assert!(matches!(
		captured.values()[0].variant(),
		ValueVariant::Object(_)
	));
	assert_eq!(
		lowered
			.origins()
			.origin(&[HirStep::new(HirField::CapturedValuesValues.id(), 0)]),
		&Origin::direct(SyntaxAnchor::root().child(SyntaxRole::ArrayElements.id(), 1))
	);
}

#[test]
fn ordered_recognition_reports_a_missing_item_after_commit() {
	let root = ast::parse("[null]");
	let (lowered, diagnostics) = hir::lower(&root);

	assert!(matches!(lowered.value(), Document::ErrorDocument(_)));
	assert_eq!(diagnostics.len(), 1);
	let diagnostic = diagnostics.iter().next().unwrap();
	assert_eq!(diagnostic.target(), HirTarget::ReservedArray.id());
	assert!(diagnostic.path().is_empty());
	assert_eq!(diagnostic.anchor(), &SyntaxAnchor::root());
	assert!(matches!(
		diagnostic.kind(),
		DiagnosticKind::PatternMismatch {
			role,
			pattern_index: 1,
			source_index: 1,
		} if *role == SyntaxRole::ArrayElements.id()
	));
}
