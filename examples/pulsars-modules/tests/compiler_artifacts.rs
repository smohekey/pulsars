use pulsars_compiler::Artifact;
use pulsars_modules::{
	compiler::{
		HirModule, HirOrigins, LoweringDiagnostics, ModuleId, ParseDiagnostics, ParsedModule, Source,
		SourceLocations,
	},
	hir,
	syntax::ast::{self, AstNode},
};

fn parse(
	module: ModuleId,
	source: &str,
) -> (
	ParsedModule,
	SourceLocations,
	ParseDiagnostics,
	HirModule,
	HirOrigins,
	LoweringDiagnostics,
) {
	let (root, parse_diagnostics) = ast::parse_with_diagnostics(source);
	let locations = ast::source_locations(&root, module);
	let syntax = root.syntax().expect("parsed root should remain current");
	let parsed = ParsedModule::new(syntax);
	let (lowered, lowering_diagnostics) = hir::lower(&parsed.ast());
	let (hir, origins) = lowered.into_parts();

	(
		parsed,
		SourceLocations::new(locations),
		ParseDiagnostics::new(parse_diagnostics),
		HirModule::new(hir),
		HirOrigins::new(origins),
		LoweringDiagnostics::new(lowering_diagnostics),
	)
}

#[test]
fn compiler_artifacts_are_send_and_sync() {
	fn assert_send_sync<T: Send + Sync>() {}

	assert_send_sync::<Source>();
	assert_send_sync::<ParsedModule>();
	assert_send_sync::<SourceLocations>();
	assert_send_sync::<ParseDiagnostics>();
	assert_send_sync::<HirModule>();
	assert_send_sync::<HirOrigins>();
	assert_send_sync::<LoweringDiagnostics>();
}

#[test]
fn artifact_addresses_preserve_the_syntax_semantic_boundary() {
	let module = ModuleId::new("main");
	let compact = parse(module.clone(), "let answer=1+2;");
	let spaced = parse(module, "let answer = 1 + 2;\n");

	assert_ne!(compact.0.content_id(), spaced.0.content_id());
	assert_ne!(compact.1.content_id(), spaced.1.content_id());
	assert_eq!(compact.3.content_id(), spaced.3.content_id());
	assert_eq!(compact.4.content_id(), spaced.4.content_id());
	assert_eq!(compact.5.content_id(), spaced.5.content_id());
}

#[test]
fn source_location_content_includes_the_language_owned_module_identity() {
	let source = "let answer = 42;";
	let left = parse(ModuleId::new("left"), source);
	let right = parse(ModuleId::new("right"), source);

	assert_eq!(left.0.content_id(), right.0.content_id());
	assert_ne!(left.1.content_id(), right.1.content_id());
	assert_ne!(
		Source::new(ModuleId::new("left"), source).content_id(),
		Source::new(ModuleId::new("right"), source).content_id()
	);
}
