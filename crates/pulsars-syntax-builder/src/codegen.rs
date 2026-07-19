use std::io::Write;

use flate2::{write::GzEncoder, Compression};
use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};
use regex_automata::{
	dfa::{dense, StartKind},
	nfa::thompson,
	util::syntax,
	MatchKind,
};

use std::collections::HashMap;
use std::fmt::Write as _;

use crate::{
	compile::mode_layout, Cardinality, Language, LanguageError, ParseTable, Role, RoleTarget,
};

impl Language {
	/// Generate Rust source for this language: the `TokenKind` / `SyntaxKind`
	/// enums and their impls (including the lexer DFA, built here), the
	/// `Language` marker, the `token_id` / `rule_kind` maps, and a `table()`
	/// loader with the compiled parse table embedded.
	///
	/// Intended to be written to `OUT_DIR` from a `build.rs` and `include!`d, so
	/// one grammar definition is the single source of truth for the lexer kinds,
	/// the syntax kinds, the DFA, and the parse table. The generated code is
	/// self-contained — it does not use `#[derive(TokenKind)]`.
	pub fn generate(&self) -> Result<String, LanguageError> {
		self.generate_with(self.compile()?)
	}

	/// Like [`generate`](Self::generate), but compiles the table *allowing* LL(1)
	/// conflicts (via [`compile_forking`](Self::compile_forking)) so the generated
	/// language is parsed with the forking driver. Required for grammars that are
	/// not LL(1) (e.g. JavaScript with arrow functions).
	pub fn generate_forking(&self) -> Result<String, LanguageError> {
		self.generate_with(self.compile_forking()?)
	}

	fn generate_with(&self, table: ParseTable) -> Result<String, LanguageError> {
		let table_bytes = table.serialize();

		let prefix = pascal_case(self.name());
		let lang = format_ident!("{prefix}");
		let token = format_ident!("{prefix}Token");
		let syntax = format_ident!("{prefix}Syntax");
		let default_mode = format_ident!("{prefix}Mode0");

		let terminals = self.terminals();
		// The error-token id sits just past the real terminals; `lookup` rejects
		// it, so the parser treats lexer error tokens as garbage to skip-and-wrap.
		let error_id = terminals.len();
		// Likewise for the error *rule*: error-recovery nodes are real nodes in a
		// malformed parse, so `Error` needs an id of its own to round-trip through
		// serialization rather than being an unmappable kind.
		let error_rule_id = self.rules().len();

		let mut token_variants = Vec::new();
		let mut token_id_arms = Vec::new();
		let mut token_name_arms = Vec::new();
		let mut from_terminal_id_arms = Vec::new();
		let mut forbidden_following_arms = Vec::new();
		let mut start_anchored_arms = Vec::new();
		let mut trivia_arms = Vec::new();
		for (id, terminal) in terminals.iter().enumerate() {
			let variant = format_ident!("{}", pascal_case(terminal.name()));
			let name = terminal.name();
			token_variants.push(quote! { #variant });
			token_id_arms.push(quote! { #token::#variant => #id });
			token_name_arms.push(quote! { #token::#variant => #name });
			from_terminal_id_arms.push(quote! { #id => #token::#variant });
			let forbidden = terminal.forbidden_following();
			if !forbidden.is_empty() {
				let pairs = forbidden.iter().map(|&(lo, hi)| quote! { (#lo, #hi) });
				forbidden_following_arms.push(quote! { #token::#variant => &[#(#pairs),*] });
			}
			if terminal.is_start_anchored() {
				start_anchored_arms.push(quote! { #token::#variant => true });
			}
			if terminal.is_trivia() {
				trivia_arms.push(quote! { #token::#variant => true });
			}
		}

		// One DFA + TokenMode impl per lexer mode. Within a mode, a terminal's
		// position is its DFA pattern id, so `to_kind` maps it back to the variant.
		let layout = mode_layout(terminals);
		let mut mode_structs = Vec::new();
		let mut mode_dfa_arms = Vec::new();
		let mut mode_to_kind_arms = Vec::new();
		for mode in 0..layout.mode_count {
			let mode_ident = format_ident!("{prefix}Mode{mode}");
			let tids = &layout.mode_terminals[mode];
			let patterns: Vec<&str> = tids.iter().map(|&tid| terminals[tid].value()).collect();
			let dfa = Dfa::build(&patterns)?;
			let to_kind_arms: Vec<TokenStream> = tids
				.iter()
				.enumerate()
				.map(|(i, &tid)| {
					let variant = format_ident!("{}", pascal_case(terminals[tid].name()));
					let pattern = i as u32;
					quote! { #pattern => #token::#variant }
				})
				.collect();
			mode_structs.push(token_mode_impl(&mode_ident, &lang, &dfa, &to_kind_arms));
			mode_dfa_arms.push(quote! { #mode => <#mode_ident as ::pulsars_syntax::TokenMode>::dfa() });
			mode_to_kind_arms
				.push(quote! { #mode => <#mode_ident as ::pulsars_syntax::TokenMode>::to_kind(value) });
		}

		// One syntax-kind variant per (non-transparent) rule. Synthetic rules are
		// transparent, so they fall through to `Error` in `rule_kind` (never
		// queried).
		let mut syntax_variants = Vec::new();
		let mut rule_kind_arms = Vec::new();
		let mut rule_id_arms = Vec::new();
		let mut syntax_name_arms = Vec::new();
		for (id, rule) in self.rules().iter().enumerate() {
			let variant = format_ident!("{}", pascal_case(rule.name()));
			let name = rule.name();
			syntax_variants.push(quote! { #variant });
			rule_kind_arms.push(quote! { #id => #syntax::#variant });
			rule_id_arms.push(quote! { #syntax::#variant => #id });
			syntax_name_arms.push(quote! { #syntax::#variant => #name });
		}

		// Override `forbidden_following` only when some terminal declares a negative
		// lookahead (`not_followed_by`); otherwise the trait default (empty) stands.
		let forbidden_following_fn = if forbidden_following_arms.is_empty() {
			quote! {}
		} else {
			quote! {
				fn forbidden_following(&self) -> &'static [(u8, u8)] {
					match self {
						#(#forbidden_following_arms,)*
						_ => &[],
					}
				}
			}
		};

		// Override `is_start_anchored` only when some terminal is start-anchored
		// (`anchored_start`, e.g. the `#!` hashbang); otherwise the trait default (false) stands.
		let is_start_anchored_fn = if start_anchored_arms.is_empty() {
			quote! {}
		} else {
			quote! {
				fn is_start_anchored(&self) -> bool {
					match self {
						#(#start_anchored_arms,)*
						_ => false,
					}
				}
			}
		};

		// Override `is_trivia` only when the language declares trivia terminals
		// (`trivia_regex`); otherwise the trait default (false) stands.
		let is_trivia_fn = if trivia_arms.is_empty() {
			quote! {}
		} else {
			quote! {
				fn is_trivia(&self) -> bool {
					match self {
						#(#trivia_arms,)*
						_ => false,
					}
				}
			}
		};

		let code = quote! {
			#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
			pub enum #token {
				#(#token_variants,)*
				Eof,
				/// Assigned to input no terminal matches, so lexing is lossless.
				Error,
			}

			#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
			pub enum #syntax {
				#(#syntax_variants,)*
				Error,
			}

			#[derive(Debug)]
			pub struct #lang;

			impl ::pulsars_syntax::Language for #lang {
				type TokenKind = #token;
				type SyntaxKind = #syntax;
			}

			impl ::pulsars_syntax::SyntaxKind for #syntax {
				type Language = #lang;

				fn error() -> Self {
					#syntax::Error
				}

				fn name(&self) -> &'static str {
					match self {
						#(#syntax_name_arms,)*
						#syntax::Error => "Error",
					}
				}

				fn rule_id(&self) -> ::core::option::Option<usize> {
					::core::option::Option::Some(match self {
						#(#rule_id_arms,)*
						#syntax::Error => #error_rule_id,
					})
				}

				fn from_rule_id(id: usize) -> ::core::option::Option<Self> {
					::core::option::Option::Some(match id {
						#(#rule_kind_arms,)*
						#error_rule_id => #syntax::Error,
						_ => return ::core::option::Option::None,
					})
				}
			}

			#(#mode_structs)*

			impl ::pulsars_syntax::TokenKind for #token {
				type Language = #lang;
				type DefaultMode = #default_mode;

				fn eof() -> Self {
					#token::Eof
				}

				fn error() -> Self {
					#token::Error
				}

				fn name(&self) -> &'static str {
					match self {
						#(#token_name_arms,)*
						#token::Eof => "Eof",
						#token::Error => "Error",
					}
				}

				fn terminal_id(&self) -> ::core::option::Option<usize> {
					::core::option::Option::Some(match self {
						#(#token_id_arms,)*
						// Eof is synthetic — it never appears in a green tree, so it has
						// nothing to serialize.
						#token::Eof => return ::core::option::Option::None,
						#token::Error => #error_id,
					})
				}

				fn mode_dfa(
					mode: usize,
				) -> &'static ::pulsars_syntax::__reexported::regex_automata::dfa::dense::DFA<&'static [u32]> {
					match mode {
						#(#mode_dfa_arms,)*
						_ => ::core::unreachable!("unknown lexer mode"),
					}
				}

				fn mode_to_kind(mode: usize, value: u32) -> Self {
					match mode {
						#(#mode_to_kind_arms,)*
						_ => ::core::unreachable!("unknown lexer mode"),
					}
				}

				fn from_terminal_id(id: usize) -> ::core::option::Option<Self> {
					::core::option::Option::Some(match id {
						#(#from_terminal_id_arms,)*
						#error_id => #token::Error,
						_ => return ::core::option::Option::None,
					})
				}

				#forbidden_following_fn

				#is_start_anchored_fn

				#is_trivia_fn
			}

			/// Map a lexed token kind to its terminal id (for the parser).
			pub fn token_id(kind: #token) -> usize {
				match kind {
					#(#token_id_arms,)*
					#token::Eof => usize::MAX,
					#token::Error => #error_id,
				}
			}

			/// Map a rule id to its syntax kind (for tree nodes).
			pub fn rule_kind(rule: usize) -> #syntax {
				match rule {
					#(#rule_kind_arms,)*
					_ => #syntax::Error,
				}
			}

			static TABLE_BYTES: &[u8] = &[#(#table_bytes,)*];

			/// The compiled LL(1) parse table for this language.
			pub fn table() -> ::pulsars_syntax::ParseTable {
				::pulsars_syntax::ParseTable::deserialize(TABLE_BYTES)
					.expect("embedded parse table is valid")
			}
		};

		Ok(format_source(code))
	}
}

/// A compiled, gzip-compressed lexer DFA plus its decompressed length.
struct Dfa {
	compressed: Vec<u8>,
	decompressed_len: usize,
}

impl Dfa {
	fn build(patterns: &[&str]) -> Result<Self, LanguageError> {
		let dfa = dense::Builder::new()
			// `MatchKind::All` makes the DFA report the *longest* match rather than
			// stopping at the first (leftmost-first) pattern: without it a keyword
			// pattern (`function`) would prune the identifier branch and `functions`
			// would mis-lex as `function` + `s`. The reader's longest-match loop then
			// picks the longest, and an equal-length tie goes to the lowest pattern id
			// (exact terminals are ordered first — see `Language::new`).
			.configure(
				dense::Config::new()
					.start_kind(StartKind::Anchored)
					.match_kind(MatchKind::All),
			)
			.syntax(syntax::Config::new().unicode(true).utf8(true))
			.thompson(thompson::Config::new().shrink(true).utf8(true))
			.build_many(patterns)
			.map_err(|error| LanguageError::InvalidPattern(error.to_string()))?;

		let (bytes, padding) = dfa.to_bytes_little_endian();
		let bytes = &bytes[padding..];
		let decompressed_len = bytes.len();

		let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
		encoder
			.write_all(bytes)
			.map_err(|error| LanguageError::InvalidPattern(error.to_string()))?;
		let compressed = encoder
			.finish()
			.map_err(|error| LanguageError::InvalidPattern(error.to_string()))?;

		Ok(Self {
			compressed,
			decompressed_len,
		})
	}
}

/// Emit a `TokenMode` impl for one lexer mode: a unit struct plus a `dfa()` that
/// rehydrates the baked, gzip-compressed DFA (into a 32-byte-aligned, exactly
/// sized buffer so `from_bytes_unchecked` is sound) and a `to_kind` mapping the
/// DFA pattern id to the token variant.
fn token_mode_impl(
	mode_ident: &Ident,
	lang: &Ident,
	dfa: &Dfa,
	to_kind_arms: &[TokenStream],
) -> TokenStream {
	let compressed = &dfa.compressed;
	let compressed_len = dfa.compressed.len();
	let decompressed_len = dfa.decompressed_len;

	quote! {
		pub struct #mode_ident;

		impl ::pulsars_syntax::TokenMode for #mode_ident {
			type Language = #lang;

			fn dfa(
			) -> &'static ::pulsars_syntax::__reexported::regex_automata::dfa::dense::DFA<&'static [u32]> {
				static COMPRESSED: [u8; #compressed_len] = [#(#compressed,)*];
				static BYTES: ::std::sync::LazyLock<::std::vec::Vec<u8>> =
					::std::sync::LazyLock::new(|| {
						use ::std::io::Write;
						let buffer = ::pulsars_syntax::__reexported::maligned::align_first::<
							u8,
							::pulsars_syntax::__reexported::maligned::A32,
						>(#decompressed_len);
						let mut decoder =
							::pulsars_syntax::__reexported::flate2::write::GzDecoder::new(buffer);
						decoder.write_all(&COMPRESSED).unwrap();
						decoder.finish().unwrap()
					});
				static DFA: ::std::sync::LazyLock<
					::pulsars_syntax::__reexported::regex_automata::dfa::dense::DFA<&'static [u32]>,
				> = ::std::sync::LazyLock::new(|| unsafe {
					::pulsars_syntax::__reexported::regex_automata::dfa::dense::DFA::from_bytes_unchecked(&BYTES)
						.unwrap()
						.0
				});

				&*DFA
			}

			fn to_kind(value: u32) -> <Self::Language as ::pulsars_syntax::Language>::TokenKind {
				match value {
					#(#to_kind_arms,)*
					_ => ::core::unreachable!("unknown DFA pattern id"),
				}
			}
		}
	}
}

/// Format a token stream as readable Rust source, falling back to the raw
/// (valid but unformatted) string if it somehow doesn't re-parse.
fn format_source(tokens: TokenStream) -> String {
	match syn::parse2::<syn::File>(tokens.clone()) {
		Ok(file) => prettyplease::unparse(&file),
		Err(_) => tokens.to_string(),
	}
}

impl Language {
	/// Generate the **strong**, per-language WIT for this grammar: a `node` variant
	/// (`syntax | token`, mirroring the green `Node` enum) over `syntax` and `token`
	/// resources, with `syntax-kind` / `token-kind` enums covering every rule and
	/// terminal. A `syntax` node has children + structural edits; a `token` is a
	/// leaf with `set-text`. This is the typed interface a language's own plugins
	/// import (the weak `pulsars:core/ast` stays for language-agnostic ones).
	pub fn generate_wit(&self, package: &str) -> String {
		let syntax_cases = wit_cases(
			self
				.rules()
				.iter()
				.map(|r| r.name().to_owned())
				.chain(["error".to_owned()]),
		);
		let token_cases = wit_cases(
			self
				.terminals()
				.iter()
				.map(|t| t.name().to_owned())
				.chain(["eof".to_owned(), "error".to_owned()]),
		);

		let syntax_kind = enum_block("syntax-kind", &syntax_cases);
		let token_kind = enum_block("token-kind", &token_cases);

		format!(
			"package {package};

/// The strongly-typed AST for this language, generated from its grammar. A `node`
/// is either a `syntax` node (interior, with children) or a `token` (a leaf). The
/// kind enums mirror the language's `SyntaxKind` / `TokenKind`.
interface ast {{
{syntax_kind}
{token_kind}
    /// A node is either a syntax node or a token (mirrors the green `Node` enum).
    variant node {{
        syntax(syntax),
        token(token),
    }}

    /// An interior node. Its `kind` is a `syntax-kind`; it has children and the
    /// structural edits (new content is parsed from `source`).
    resource syntax {{
        kind: func() -> syntax-kind;
        span: func() -> tuple<u32, u32>;
        text: func() -> string;
        children: func() -> list<node>;
        child: func(index: u32) -> option<node>;
        parent: func() -> option<syntax>;
        replace: func(source: string);
        insert-child: func(index: u32, source: string) -> node;
        remove-child: func(index: u32);
    }}

    /// A leaf token: no children. `set-text` swaps its text (e.g. a rename).
    resource token {{
        kind: func() -> token-kind;
        span: func() -> tuple<u32, u32>;
        text: func() -> string;
        parent: func() -> option<syntax>;
        set-text: func(text: string);
    }}

    /// The root (module) node of the parsed tree.
    root: func() -> syntax;
}}
"
		)
	}
}

impl Language {
	/// Generate the **strong, typed Rust `ast` layer**: a newtype per syntax kind
	/// backed by a shared [`SyntaxEditor`] handle (stable across edits), plus role
	/// accessors and *mutators* (from `named()` captures).
	///
	/// Reads resolve children by kind: `Option<T>` for a single/optional role, an
	/// `impl Iterator<Item = T>` for a `Many` role, `Option<String>` for a token
	/// role. Mutators delegate to the editor: `set_<role>` replaces a node in place
	/// (Optional roles also get `clear_<role>`), and a `Many` role yields
	/// `push_<role>` / `insert_<role>` / `remove_<role>`. Because every newtype holds
	/// a `Handle` into one shared `Rc<RefCell<SyntaxEditor>>`, a read taken before an
	/// edit still names the right node afterwards (path rebasing in the editor).
	///
	/// Emitted to `OUT_DIR` and `include!`d into a `pub mod ast` of the language
	/// crate; it references the crate's generated `Javascript`-style `Language` impl
	/// (and its free `table`/`token_id`/`rule_kind` fns) as `super::{Prefix}`.
	pub fn generate_ast(&self) -> String {
		let prefix = pascal_case(self.name());
		// Trivia kind names — so the operator-token accessor skips whitespace/comments
		// interleaved as token children and lands on the real operator.
		let trivia_match = {
			let arms = self
				.terminals()
				.iter()
				.filter(|t| t.is_trivia())
				.map(|t| format!("{:?}", t.name()))
				.collect::<Vec<_>>();
			if arms.is_empty() {
				"false".to_owned()
			} else {
				format!("matches!(kind, {})", arms.join(" | "))
			}
		};
		let roles = self.roles();
		let role_map: HashMap<&str, &Vec<crate::Role>> =
			roles.iter().map(|(n, r)| (n.as_str(), r)).collect();
		// The root rule (first declared) is the entry point of `parse`.
		let root_ty = self
			.rules()
			.first()
			.map(|r| pascal_case(r.name()))
			.unwrap_or_else(|| "Module".to_owned());

		// Categories (transparent Pratt rules): a role targeting one resolves to *any*
		// of its member kinds. They become enums, not newtypes; their member rules are
		// the variants.
		let categories = self.categories();
		let category_set: std::collections::HashSet<&str> =
			categories.iter().map(|(n, _)| n.as_str()).collect();

		let mut body = String::new();
		for rule in self.rules() {
			let name = rule.name();
			// A category is generated as an enum below, not a newtype here.
			if category_set.contains(name) {
				continue;
			}
			let ty = pascal_case(name);
			let _ = write!(
				body,
				"\n#[derive(Clone)]\npub struct {ty} {{ editor: Editor, handle: Handle }}\n\
				 impl AstNode for {ty} {{\n\
				 \tfn matches_kind(kind: Kind) -> bool {{ kind == super::{prefix}Syntax::{ty} }}\n\
				 \tfn cast(editor: &Editor, handle: Handle) -> Option<Self> {{\n\
				 \t\tlet matches = editor.borrow().syntax_kind(handle) == Some(super::{prefix}Syntax::{ty});\n\
				 \t\tmatches.then(|| Self {{ editor: editor.clone(), handle }})\n\t}}\n\
				 \tfn handle(&self) -> Handle {{ self.handle }}\n\
				 \tfn editor(&self) -> &Editor {{ &self.editor }}\n}}\n\
				 impl {ty} {{\n\
				 \t/// Parse `source` as this kind's rule into a fresh standalone node — the\n\
				 \t/// way to build a typed value for a `set_*`/`push_*`/`insert_*` mutator.\n\
				 \tpub fn parse(source: &str) -> Option<Self> {{ parse_as(rule_of_kind({name:?})?, source) }}\n}}\n"
			);

			let Some(rule_roles) = role_map.get(name) else {
				continue;
			};
			let _ = write!(body, "impl {ty} {{\n");
			// Ordinal per (target) for single-cardinality roles, so two roles with the
			// same target (`consequent`/`alternate`) read the 0th and 1st such child.
			let mut ordinal: HashMap<String, usize> = HashMap::new();
			for role in rule_roles.iter() {
				// `raw` is the snake-cased role name; `accessor` is it escaped for use as a
				// bare method name when it collides with a Rust keyword (`type` → `r#type`).
				// Prefixed methods (`set_`/`push_`/…) use `raw` — `set_type` needs no escape,
				// and `set_r#type` would be malformed. (`super`/`self` etc. can't be raw at
				// all, so such role names are avoided in the grammar.)
				let raw = role.name.replace('-', "_");
				let accessor = escape_ident(&raw);
				match &role.target {
					RoleTarget::Rule(target) => {
						let tty = pascal_case(target);
						if role.cardinality == Cardinality::Many {
							// A `Many` role sharing its target with earlier single roles (e.g.
							// `call`'s `callee` then `argument`, both `Expr`) must skip the
							// children those single roles already claim.
							let offset = *ordinal.get(&format!("rule:{tty}")).unwrap_or(&0);
							// The single-item mutators name one element, so they use the role's
							// singular: a `commands` role yields `push_command` (heuristic), or the
							// author's explicit item name from `named_as`.
							let one = mutator_base(role);
							let _ = write!(
								body,
								"\tpub fn {accessor}(&self) -> impl Iterator<Item = {tty}> {{ children(&self.editor, self.handle).skip({offset}) }}\n\
								 \tpub fn push_{one}(&self, value: &{tty}) -> bool {{\n\
								 \t\tlet Some(green) = green_of(value) else {{ return false; }};\n\
								 \t\tlet count = self.editor.borrow().child_count(self.handle).unwrap_or(0);\n\
								 \t\tself.editor.borrow_mut().insert_child_node(self.handle, count.saturating_sub(1), green).is_some()\n\t}}\n\
								 \tpub fn insert_{one}(&self, at: usize, value: &{tty}) -> bool {{\n\
								 \t\tlet Some(green) = green_of(value) else {{ return false; }};\n\
								 \t\tlet index = nth_child_index::<{tty}>(&self.editor, self.handle, at + {offset})\n\
								 \t\t\t.unwrap_or_else(|| self.editor.borrow().child_count(self.handle).unwrap_or(1).saturating_sub(1));\n\
								 \t\tself.editor.borrow_mut().insert_child_node(self.handle, index, green).is_some()\n\t}}\n\
								 \tpub fn remove_{one}(&self, at: usize) -> bool {{\n\
								 \t\tmatch nth_child_index::<{tty}>(&self.editor, self.handle, at + {offset}) {{\n\
								 \t\t\tSome(index) => self.editor.borrow_mut().remove_child(self.handle, index),\n\
								 \t\t\tNone => false,\n\t\t}}\n\t}}\n"
							);
						} else {
							let n = ordinal.entry(format!("rule:{tty}")).or_insert(0);
							let idx = *n;
							*n += 1;
							let _ = write!(
								body,
								"\tpub fn {accessor}(&self) -> Option<{tty}> {{ nth_child(&self.editor, self.handle, {idx}) }}\n\
								 \tpub fn set_{raw}(&self, value: &{tty}) -> bool {{\n\
								 \t\tlet Some(green) = green_of(value) else {{ return false; }};\n\
								 \t\tmatch self.{accessor}() {{\n\
								 \t\t\tSome(node) => self.editor.borrow_mut().replace_with_node(node.handle(), green),\n\
								 \t\t\tNone => false,\n\t\t}}\n\t}}\n"
							);
							if role.cardinality == Cardinality::Optional {
								let _ = write!(
									body,
									"\tpub fn clear_{raw}(&self) -> bool {{ clear_optional::<{tty}>(&self.editor, self.handle, {idx}) }}\n"
								);
							}
						}
					}
					RoleTarget::Terminal(kind) => {
						if role.cardinality == Cardinality::Many {
							let _ = write!(
								body,
								"\tpub fn {accessor}(&self) -> impl Iterator<Item = String> {{ all_tokens(&self.editor, self.handle, {kind:?}).into_iter() }}\n"
							);
						} else {
							let n = ordinal.entry(format!("tok:{kind}")).or_insert(0);
							let idx = *n;
							*n += 1;
							let _ = write!(
								body,
								"\tpub fn {accessor}(&self) -> Option<String> {{ nth_token(&self.editor, self.handle, {kind:?}, {idx}) }}\n\
								 \tpub fn set_{raw}(&self, text: &str) -> bool {{\n\
								 \t\tmatch nth_token_handle(&self.editor, self.handle, {kind:?}, {idx}) {{\n\
								 \t\t\tSome(h) => self.editor.borrow_mut().set_token_text(h, text),\n\
								 \t\t\tNone => false,\n\t\t}}\n\t}}\n"
							);
						}
					}
					RoleTarget::AnyToken => {
						// The operator token — captured by kind-agnostic position so `a + b`
						// (`binary` with `+`) reads differently from `a * b`. Always single.
						let n = ordinal.entry("anytoken".to_owned()).or_insert(0);
						let idx = *n;
						*n += 1;
						let _ = write!(
							body,
							"\tpub fn {accessor}(&self) -> Option<String> {{ nth_any_token(&self.editor, self.handle, {idx}) }}\n\
							 \tpub fn set_{raw}(&self, text: &str) -> bool {{\n\
							 \t\tmatch nth_any_token_handle(&self.editor, self.handle, {idx}) {{\n\
							 \t\t\tSome(h) => self.editor.borrow_mut().set_token_text(h, text),\n\
							 \t\t\tNone => false,\n\t\t}}\n\t}}\n"
						);
					}
				}
			}
			let _ = write!(body, "}}\n");
		}

		// Category enums: one variant per member newtype. `cast` tries each member;
		// `matches_kind`/`handle`/`editor` dispatch over them. A category role resolves
		// to whichever member a child is — the typed sum of a transparent Pratt rule.
		for (category, members) in &categories {
			let ty = pascal_case(category);
			let variants = members
				.iter()
				.map(|m| {
					let v = pascal_case(m);
					format!("\t{v}({v}),")
				})
				.collect::<Vec<_>>()
				.join("\n");
			let matches = members
				.iter()
				.map(|m| format!("{}::matches_kind(kind)", pascal_case(m)))
				.collect::<Vec<_>>()
				.join(" || ");
			let casts = members
				.iter()
				.map(|m| {
					let v = pascal_case(m);
					format!(
						"\t\tif let Some(node) = {v}::cast(editor, handle) {{ return Some(Self::{v}(node)); }}"
					)
				})
				.collect::<Vec<_>>()
				.join("\n");
			let handle_arms = members
				.iter()
				.map(|m| format!("Self::{0}(n) => n.handle()", pascal_case(m)))
				.collect::<Vec<_>>()
				.join(", ");
			let editor_arms = members
				.iter()
				.map(|m| format!("Self::{0}(n) => n.editor()", pascal_case(m)))
				.collect::<Vec<_>>()
				.join(", ");
			let _ = write!(
				body,
				"\n#[derive(Clone)]\npub enum {ty} {{\n{variants}\n}}\n\
				 impl AstNode for {ty} {{\n\
				 \tfn matches_kind(kind: Kind) -> bool {{ {matches} }}\n\
				 \tfn cast(editor: &Editor, handle: Handle) -> Option<Self> {{\n{casts}\n\t\tNone\n\t}}\n\
				 \tfn handle(&self) -> Handle {{ match self {{ {handle_arms} }} }}\n\
				 \tfn editor(&self) -> &Editor {{ match self {{ {editor_arms} }} }}\n}}\n\
				 impl {ty} {{\n\
				 \t/// Parse `source` as this category's (Pratt) rule into a fresh node.\n\
				 \tpub fn parse(source: &str) -> Option<Self> {{ parse_as(rule_of_kind_any({category:?})?, source) }}\n}}\n"
			);
		}

		// The runtime role table: the same role data as plain data, so a host serving
		// the WIT value-views can resolve a node's children by kind + ordinal and build
		// the view record dynamically. Mirrors the accessor ordinal logic above.
		let _ = write!(
			body,
			"\n/// Runtime role descriptors per syntax kind (the data form of `named()`\n\
			 /// captures) — drives a host serving the WIT `as-<kind>` value-views.\n\
			 #[allow(dead_code)]\n\
			 pub fn ast_roles() -> &'static [(&'static str, &'static [pulsars_syntax::RoleSpec])] {{\n\
			 \tuse pulsars_syntax::{{RoleArity, RoleSpec}};\n\
			 \t&[\n"
		);
		for (rule, rule_roles) in self.roles() {
			let _ = write!(body, "\t\t({rule:?}, &[\n");
			let mut ordinal: HashMap<String, usize> = HashMap::new();
			for role in rule_roles.iter() {
				let field = kebab_case(&role.name);
				let (target, is_token) = match &role.target {
					RoleTarget::Rule(target) => (target.clone(), false),
					RoleTarget::Terminal(kind) => (kind.clone(), true),
					// Empty target + token = "any token by ordinal" (the operator token).
					RoleTarget::AnyToken => (String::new(), true),
				};
				let key = if target.is_empty() {
					"anytoken".to_owned()
				} else if is_token {
					format!("tok:{target}")
				} else {
					format!("rule:{target}")
				};
				let (arity, ord) = match role.cardinality {
					// `ordinal` on a `Many` role is the *offset*: how many single roles of
					// the same target precede it (so a host skips them — e.g. `call`'s
					// `callee` before its `argument`s, both the `expr` category).
					Cardinality::Many => ("Many", *ordinal.get(&key).unwrap_or(&0)),
					single => {
						let n = ordinal.entry(key).or_insert(0);
						let idx = *n;
						*n += 1;
						(
							if single == Cardinality::One {
								"One"
							} else {
								"Optional"
							},
							idx,
						)
					}
				};
				let _ = write!(
					body,
					"\t\t\tRoleSpec {{ name: {field:?}, target: {target:?}, is_token: {is_token}, arity: RoleArity::{arity}, ordinal: {ord} }},\n"
				);
			}
			let _ = write!(body, "\t\t]),\n");
		}
		let _ = write!(body, "\t]\n}}\n");

		// The category membership table: a host serving the WIT value-views resolves a
		// role whose target is a category (a transparent Pratt rule) to *any* of its
		// member kinds, mirroring the Rust category enum.
		let _ = write!(
			body,
			"\n/// Category membership: `(category, member kinds)` per transparent rule —\n\
			 /// lets a host resolve a category-targeting role to any member kind.\n\
			 #[allow(dead_code)]\n\
			 pub fn ast_categories() -> &'static [(&'static str, &'static [&'static str])] {{\n\
			 \t&[\n"
		);
		for (category, members) in &categories {
			let members = members
				.iter()
				.map(|m| format!("{m:?}"))
				.collect::<Vec<_>>()
				.join(", ");
			let _ = write!(body, "\t\t({category:?}, &[{members}]),\n");
		}
		let _ = write!(body, "\t]\n}}\n");

		let header = format!(
			"// Generated typed AST for `{name}` — editor-backed newtypes with role\n\
			 // accessors and mutators over the weak tree. Stable handles survive edits.\n\
			 // Do not edit.\n\
			 use std::cell::RefCell;\n\
			 use std::rc::Rc;\n\
			 use std::sync::LazyLock;\n\n\
			 use pulsars_syntax::{{parse_fragment, Handle, Node, ParseTable, SyntaxEditor, SyntaxKind}};\n\n\
			 /// A shared, mutable editor over one parsed tree. Every typed node holds a\n\
			 /// clone of this `Rc` plus a stable `Handle`, so edits through one node are\n\
			 /// visible through the others.\n\
			 pub type Editor = Rc<RefCell<SyntaxEditor<'static, super::{prefix}>>>;\n\n\
			 /// The language's typed syntax-kind enum — role resolution dispatches on it.\n\
			 pub type Kind = super::{prefix}Syntax;\n\n\
			 /// The compiled parse table, built once.\n\
			 static TABLE: LazyLock<ParseTable> = LazyLock::new(super::table);\n\n\
			 /// A typed AST node: a stable handle into a shared [`Editor`], of a known kind.\n\
			 /// Mutators take *typed* values (built with [`AstNode::parse`] or read from a\n\
			 /// tree), never raw source — the role's grammar type is enforced at the call.\n\
			 pub trait AstNode: Sized {{\n\
			 \tfn matches_kind(kind: Kind) -> bool;\n\
			 \tfn cast(editor: &Editor, handle: Handle) -> Option<Self>;\n\
			 \tfn handle(&self) -> Handle;\n\
			 \tfn editor(&self) -> &Editor;\n\
			 }}\n\n\
			 /// Parse `source` as `rule` into a fresh standalone node, cast to `T`.\n\
			 #[allow(dead_code)]\n\
			 fn parse_as<T: AstNode>(rule: usize, source: &str) -> Option<T> {{\n\
			 \tlet (fragment, _diagnostics) = parse_fragment::<super::{prefix}, _, _>(&TABLE, source, rule, super::token_id, super::rule_kind);\n\
			 \tlet mut editor = SyntaxEditor::new(fragment, &TABLE, super::token_id, super::rule_kind);\n\
			 \tlet handle = editor.root_handle();\n\
			 \tlet editor: Editor = Rc::new(RefCell::new(editor));\n\
			 \tT::cast(&editor, handle)\n}}\n\n\
			 /// Parse `source` into the typed root node over a fresh shared editor.\n\
			 pub fn parse(source: &str) -> {root_ty} {{\n\
			 \tlet (tree, _diagnostics) = pulsars_syntax::parse::<super::{prefix}, _, _>(&TABLE, source, super::token_id, super::rule_kind);\n\
			 \tlet mut editor = SyntaxEditor::new(tree.root().clone(), &TABLE, super::token_id, super::rule_kind);\n\
			 \tlet root = editor.root_handle();\n\
			 \tlet editor: Editor = Rc::new(RefCell::new(editor));\n\
			 \t{root_ty}::cast(&editor, root).expect(\"root casts to the typed root node\")\n}}\n\n\
			 /// The non-transparent rule whose syntax kind is `kind` (inverse of `rule_kind`).\n\
			 #[allow(dead_code)]\n\
			 fn rule_of_kind(kind: &str) -> Option<usize> {{\n\
			 \t(0..TABLE.rule_count()).find(|&r| !TABLE.is_transparent(r) && super::rule_kind(r).name() == kind)\n}}\n\n\
			 /// Like `rule_of_kind` but includes transparent rules — for a category (the\n\
			 /// transparent Pratt rule), whose fragment is a whole expression.\n\
			 #[allow(dead_code)]\n\
			 fn rule_of_kind_any(kind: &str) -> Option<usize> {{\n\
			 \t(0..TABLE.rule_count()).find(|&r| super::rule_kind(r).name() == kind)\n}}\n\n\
			 /// The green node backing a typed value, cloned out for splicing into another\n\
			 /// tree (green nodes are position-independent, so this moves a subtree freely).\n\
			 #[allow(dead_code)]\n\
			 fn green_of<T: AstNode>(value: &T) -> Option<Node<super::{prefix}>> {{\n\
			 \tSome(value.editor().borrow().resolve(value.handle())?.green().clone())\n}}\n\n\
			 /// Green-child indices of `parent`'s syntax children of kind `kind`, in order.\n\
			 #[allow(dead_code)]\n\
			 fn matching_indices<T: AstNode>(editor: &Editor, parent: Handle) -> Vec<usize> {{\n\
			 \tlet ed = editor.borrow();\n\
			 \tmatch ed.resolve(parent) {{\n\
			 \t\tSome(cursor) => cursor.children().iter().enumerate()\n\
			 \t\t\t.filter(|(_, c)| c.syntax_kind().is_some_and(T::matches_kind)).map(|(i, _)| i).collect(),\n\
			 \t\tNone => Vec::new(),\n\t}}\n}}\n\n\
			 /// The green-child index of the `n`-th syntax child of kind `kind`.\n\
			 #[allow(dead_code)]\n\
			 fn nth_child_index<T: AstNode>(editor: &Editor, parent: Handle, n: usize) -> Option<usize> {{\n\
			 \tmatching_indices::<T>(editor, parent).into_iter().nth(n)\n}}\n\n\
			 /// The `n`-th child castable to `T` (by `T::KIND`), as a typed node.\n\
			 #[allow(dead_code)]\n\
			 fn nth_child<T: AstNode>(editor: &Editor, parent: Handle, n: usize) -> Option<T> {{\n\
			 \tlet index = matching_indices::<T>(editor, parent).into_iter().nth(n)?;\n\
			 \tlet handle = editor.borrow_mut().child(parent, index)?;\n\
			 \tT::cast(editor, handle)\n}}\n\n\
			 /// All children castable to `T`, lazily minting handles from a cloned editor.\n\
			 #[allow(dead_code)]\n\
			 fn children<T: AstNode>(editor: &Editor, parent: Handle) -> impl Iterator<Item = T> {{\n\
			 \tlet editor = editor.clone();\n\
			 \tmatching_indices::<T>(&editor, parent).into_iter().filter_map(move |i| {{\n\
			 \t\tlet handle = editor.borrow_mut().child(parent, i)?;\n\
			 \t\tT::cast(&editor, handle)\n\t}})\n}}\n\n\
			 /// The text of the `n`-th token child of kind `kind`.\n\
			 #[allow(dead_code)]\n\
			 fn nth_token(editor: &Editor, parent: Handle, kind: &str, n: usize) -> Option<String> {{\n\
			 \tlet ed = editor.borrow();\n\
			 \tlet cursor = ed.resolve(parent)?;\n\
			 \tcursor.children().iter().filter(|c| c.is_token() && c.kind() == kind).nth(n).map(|c| c.text())\n}}\n\n\
			 /// The text of every token child of kind `kind`.\n\
			 #[allow(dead_code)]\n\
			 fn all_tokens(editor: &Editor, parent: Handle, kind: &str) -> Vec<String> {{\n\
			 \tlet ed = editor.borrow();\n\
			 \tmatch ed.resolve(parent) {{\n\
			 \t\tSome(cursor) => cursor.children().iter().filter(|c| c.is_token() && c.kind() == kind).map(|c| c.text()).collect(),\n\
			 \t\tNone => Vec::new(),\n\t}}\n}}\n\n\
			 /// A handle to the `n`-th token child of kind `kind` (for in-place text edits).\n\
			 #[allow(dead_code)]\n\
			 fn nth_token_handle(editor: &Editor, parent: Handle, kind: &str, n: usize) -> Option<Handle> {{\n\
			 \tlet index = {{\n\
			 \t\tlet ed = editor.borrow();\n\
			 \t\tlet cursor = ed.resolve(parent)?;\n\
			 \t\tcursor.children().iter().enumerate().filter(|(_, c)| c.is_token() && c.kind() == kind).map(|(i, _)| i).nth(n)?\n\t}};\n\
			 \teditor.borrow_mut().child(parent, index)\n}}\n\n\
			 /// Whether `kind` is a trivia terminal (whitespace / comments), interleaved\n\
			 /// as token children but skipped by the operator-token accessor.\n\
			 #[allow(dead_code)]\n\
			 fn is_trivia_kind(kind: &str) -> bool {{ {trivia_match} }}\n\n\
			 /// The text of the `n`-th token child of *any* kind (the operator token of a\n\
			 /// Pratt node — what fixes `binary` to `+` vs `*`).\n\
			 #[allow(dead_code)]\n\
			 fn nth_any_token(editor: &Editor, parent: Handle, n: usize) -> Option<String> {{\n\
			 \tlet ed = editor.borrow();\n\
			 \tlet cursor = ed.resolve(parent)?;\n\
			 \tcursor.children().iter().filter(|c| c.is_token() && !is_trivia_kind(c.kind())).nth(n).map(|c| c.text())\n}}\n\n\
			 /// A handle to the `n`-th token child of any kind (for in-place operator edits).\n\
			 #[allow(dead_code)]\n\
			 fn nth_any_token_handle(editor: &Editor, parent: Handle, n: usize) -> Option<Handle> {{\n\
			 \tlet index = {{\n\
			 \t\tlet ed = editor.borrow();\n\
			 \t\tlet cursor = ed.resolve(parent)?;\n\
			 \t\tcursor.children().iter().enumerate().filter(|(_, c)| c.is_token() && !is_trivia_kind(c.kind())).map(|(i, _)| i).nth(n)?\n\t}};\n\
			 \teditor.borrow_mut().child(parent, index)\n}}\n\n\
			 /// Remove the `n`-th syntax child of kind `kind`, plus an immediately\n\
			 /// preceding delimiter token (e.g. the `else` keyword before an alternate).\n\
			 #[allow(dead_code)]\n\
			 fn clear_optional<T: AstNode>(editor: &Editor, parent: Handle, n: usize) -> bool {{\n\
			 \tlet Some(index) = nth_child_index::<T>(editor, parent, n) else {{ return false; }};\n\
			 \tif !editor.borrow_mut().remove_child(parent, index) {{ return false; }}\n\
			 \tif index > 0 {{\n\
			 \t\tlet prev = editor.borrow_mut().child(parent, index - 1);\n\
			 \t\tlet prev_is_token = prev.and_then(|h| editor.borrow().is_token(h)) == Some(true);\n\
			 \t\tif prev_is_token {{ editor.borrow_mut().remove_child(parent, index - 1); }}\n\t}}\n\
			 \ttrue\n}}\n",
			name = self.name()
		);

		format!("{header}{body}")
	}
}

impl Language {
	/// Generate the **strong value-view WIT** for non-Rust guests: one `<kind>`
	/// record per annotated rule (its `named()` roles, typed by
	/// cardinality over the weak `node`), plus an `as-<kind>` cast. A versioned
	/// package that **imports** the stable weak `node` from `pulsars:core/ast`;
	/// fields are weak `node` handles (the guest casts further), mirroring the Rust
	/// `ast` layer's kind-tagged newtypes. The host resolves roles when serving the
	/// `as-*` funcs.
	pub fn generate_value_view_wit(&self, package: &str) -> String {
		let mut records = String::new();
		let mut casts = String::new();

		let role_bearing: std::collections::HashSet<String> =
			self.roles().iter().map(|(r, _)| r.clone()).collect();

		for (rule, roles) in self.roles() {
			let kind = wit_escape(&kebab_case(&rule));
			// The record is named for the kind directly (`if-statement`), not
			// `if-statement-view`: "view" is the internal value-view strategy, not part
			// of the guest-facing contract. `as-<kind>` already conveys the cast.
			let view = kind.clone();
			let fields = roles
				.iter()
				.map(|r| {
					format!(
						"        {}: {},",
						wit_escape(&kebab_case(&r.name)),
						wit_field_type(r)
					)
				})
				.collect::<Vec<_>>()
				.join("\n");
			let _ = std::fmt::Write::write_fmt(
				&mut records,
				format_args!("    record {view} {{\n{fields}\n    }}\n"),
			);
			let _ = std::fmt::Write::write_fmt(
				&mut casts,
				format_args!("    as-{kind}: func(n: borrow<node>) -> option<{view}>;\n"),
			);
		}

		// Category **variants**: the typed sum of a transparent (Pratt) rule. Each arm
		// carries the member's record if it has one, else the weak `node` (an atom).
		// Recursion forbids a member field being the variant, so descend with `as-*`.
		let mut variants = String::new();
		for (category, members) in self.categories() {
			let cat = wit_escape(&kebab_case(&category));
			let arms = members
				.iter()
				.map(|member| {
					let case = wit_escape(&kebab_case(member));
					let payload = if role_bearing.contains(member) {
						case.clone()
					} else {
						"node".to_owned()
					};
					format!("        {case}({payload}),")
				})
				.collect::<Vec<_>>()
				.join("\n");
			let _ = std::fmt::Write::write_fmt(
				&mut variants,
				format_args!("    variant {cat} {{\n{arms}\n    }}\n"),
			);
			let _ = std::fmt::Write::write_fmt(
				&mut casts,
				format_args!("    as-{cat}: func(n: borrow<node>) -> option<{cat}>;\n"),
			);
		}

		format!(
			"package {package};

/// Strong, typed views over the AST, generated from the grammar's `named()` roles.
/// Imports the stable weak `node` (`pulsars:core/ast`). `as-<kind>` returns a record
/// of that node's roles; `as-<category>` returns a variant over a sum kind's members.
/// Fields are weak `node`s — cast further with another `as-*`. Regenerated as the
/// grammar evolves (see the `emit_value_view_wit` example).
interface ast {{
    use pulsars:core/ast.{{node}};

{records}{variants}
{casts}}}
"
		)
	}
}

/// The WIT type of a role field: a weak `node` (or token text), wrapped by
/// cardinality (`option<>` / `list<>`).
fn wit_field_type(role: &crate::Role) -> &'static str {
	let token = matches!(role.target, RoleTarget::Terminal(_) | RoleTarget::AnyToken);
	match (token, role.cardinality) {
		(false, Cardinality::One) => "node",
		(false, Cardinality::Optional) => "option<node>",
		(false, Cardinality::Many) => "list<node>",
		(true, Cardinality::One) => "string",
		(true, Cardinality::Optional) => "option<string>",
		(true, Cardinality::Many) => "list<string>",
	}
}

/// Guard a role name that collides with a Rust keyword.
fn escape_ident(name: &str) -> String {
	const KEYWORDS: &[&str] = &[
		"as", "break", "const", "continue", "crate", "else", "enum", "extern", "false", "fn", "for",
		"if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "ref", "return", "self",
		"static", "struct", "super", "trait", "true", "type", "unsafe", "use", "where", "while",
		"async", "await", "dyn",
	];
	if KEYWORDS.contains(&name) {
		format!("r#{name}")
	} else {
		name.to_owned()
	}
}

/// Render an enum body of WIT cases, indented.
fn enum_block(name: &str, cases: &[String]) -> String {
	let body = cases
		.iter()
		.map(|c| format!("        {c},"))
		.collect::<Vec<_>>()
		.join("\n");
	format!("    enum {name} {{\n{body}\n    }}")
}

/// Kebab-case + WIT-keyword-escape each name, deduplicated in first-seen order.
fn wit_cases(names: impl IntoIterator<Item = String>) -> Vec<String> {
	let mut seen = std::collections::HashSet::new();
	names
		.into_iter()
		.map(|n| wit_escape(&kebab_case(&n)))
		.filter(|c| seen.insert(c.clone()))
		.collect()
}

/// `Identifier` → `identifier`, `LParen` → `l-paren`, `import-declaration` stays.
fn kebab_case(name: &str) -> String {
	let mut out = String::new();
	let mut prev_alnum = false;
	for ch in name.chars() {
		if ch == '_' || ch == '-' || ch == ' ' {
			if !out.ends_with('-') && !out.is_empty() {
				out.push('-');
			}
			prev_alnum = false;
		} else if ch.is_ascii_uppercase() {
			if prev_alnum {
				out.push('-');
			}
			out.push(ch.to_ascii_lowercase());
			prev_alnum = true;
		} else {
			out.push(ch);
			prev_alnum = ch.is_ascii_alphanumeric();
		}
	}
	out
}

/// `%`-escape WIT keywords so a kind/role named `import`/`async`/`type`/… is still
/// a valid WIT identifier. The set mirrors the lexer keyword table in `wit-parser`
/// (currently 0.251.0, `src/ast/lex.rs`) — keep it in sync when bumping the toolchain,
/// or a newly-keyworded role name will emit unescaped and break `cargo component build`.
fn wit_escape(case: &str) -> String {
	const KEYWORDS: &[&str] = &[
		"use", "type", "func", "u8", "u16", "u32", "u64", "s8", "s16", "s32", "s64", "f32",
		"f64", "char", "resource", "own", "borrow", "record", "flags", "variant", "enum",
		"bool", "string", "option", "result", "future", "stream", "error-context", "list",
		"map", "as", "from", "static", "interface", "tuple", "world", "import", "export",
		"package", "constructor", "include", "with", "async",
	];
	if KEYWORDS.contains(&case) {
		format!("%{case}")
	} else {
		case.to_owned()
	}
}

/// Singularize the final word of a snake_cased role name, for the collection
/// mutators of a `Many` role (`push_`/`insert_`/`remove_`): a role named
/// `commands` yields `push_command`, `properties` → `push_property`. Only the
/// last segment changes, so `type_arguments` → `type_argument`. The read
/// accessor keeps the plural role name (it returns many).
///
/// The single-word singularization is delegated to the `pluralizer` crate, whose
/// rule set (plus irregulars) handles the cases a naive suffix-strip gets wrong:
/// `cases` → `case`, `status` → `status`, `cookies` → `cookie`, `children` →
/// `child`. (`caches` → `cach` remains ambiguous — cf. `matches` → `match` — and
/// no inflection library resolves it.)
pub(crate) fn singularize(name: &str) -> String {
	let (head, last) = match name.rsplit_once('_') {
		Some((head, last)) => (Some(head), last),
		None => (None, name),
	};
	// `count == 1` singularizes; `include_count == false` returns just the word.
	let singular = pluralizer::pluralize(last, 1, false);
	match head {
		Some(head) => format!("{head}_{singular}"),
		None => singular,
	}
}

/// Derive the base a `Many` role's collection mutators are named from (`push_<base>`,
/// `insert_<base>`, `remove_<base>`): the author's explicit item name if one was given
/// via [`named_as`](crate::named_as) or [`PrattRole::singular`](crate::PrattRole), else
/// the heuristic singular of the role name. Normalized to a snake_case identifier.
///
/// Runs inflection, so it is called **once per role**, by
/// [`resolve_roles`](crate::roles::resolve_roles) at grammar construction. Everything
/// downstream reads the stored result via [`mutator_base`].
pub(crate) fn derive_mutator_base(role: &Role) -> String {
	match &role.singular {
		Some(item) => item.replace('-', "_"),
		None => singularize(&role.name.replace('-', "_")),
	}
}

/// The collection-mutator base of an already-resolved `Many` rule-role.
///
/// Reads the value [`resolve_roles`](crate::roles::resolve_roles) stored at construction
/// rather than re-deriving it. That matters because `pluralizer`'s inflection rules are a
/// mutable global: re-running them here would let a process that adds a rule after
/// validation generate method names the collision check never saw, silently producing an
/// AST that does not compile.
pub(crate) fn mutator_base(role: &Role) -> String {
	debug_assert!(
		role.singular.is_some(),
		"role `{}` reached codegen unresolved — `Language::new` must run `resolve_roles`",
		role.name
	);

	role
		.singular
		.clone()
		.unwrap_or_else(|| derive_mutator_base(role))
}

/// Every Rust method name `generate_ast` emits for `role` inside its rule's `impl`
/// block: the read accessor, plus any `set_`/`clear_`/`push_`/`insert_`/`remove_`
/// mutators the role's target and cardinality produce. This is the single source
/// of truth for the collision validator in `roles.rs` — keep it in step with the
/// per-role `write!`s above. Names use the unescaped `raw` form (`type`, not
/// `r#type`) since raw-identifier escaping does not change method identity.
pub(crate) fn role_method_names(role: &Role) -> Vec<String> {
	let raw = role.name.replace('-', "_");
	let mut names = vec![raw.clone()]; // the read accessor
	match &role.target {
		RoleTarget::Rule(_) => match role.cardinality {
			Cardinality::Many => {
				let one = mutator_base(role);
				names.push(format!("push_{one}"));
				names.push(format!("insert_{one}"));
				names.push(format!("remove_{one}"));
			}
			Cardinality::One => names.push(format!("set_{raw}")),
			Cardinality::Optional => {
				names.push(format!("set_{raw}"));
				names.push(format!("clear_{raw}"));
			}
		},
		// A `Many` terminal role has a read accessor only; a single one also gets `set_`.
		RoleTarget::Terminal(_) => {
			if role.cardinality != Cardinality::Many {
				names.push(format!("set_{raw}"));
			}
		}
		RoleTarget::AnyToken => names.push(format!("set_{raw}")),
	}
	names
}

/// `expr` → `Expr`, `lparen` / `l-paren` → `LParen`, `Number` → `Number`.
fn pascal_case(name: &str) -> String {
	name
		.split(|c: char| c == '_' || c == '-' || c == ' ')
		.filter(|word| !word.is_empty())
		.map(|word| {
			let mut chars = word.chars();
			match chars.next() {
				Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
				None => String::new(),
			}
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use super::singularize;

	#[test]
	fn singularizes_collection_mutator_names() {
		assert_eq!(singularize("commands"), "command");
		assert_eq!(singularize("arguments"), "argument");
		assert_eq!(singularize("properties"), "property");
		assert_eq!(singularize("classes"), "class");
		assert_eq!(singularize("boxes"), "box");
		assert_eq!(singularize("matches"), "match");
		// Ambiguous suffixes a naive strip mangles (the codex-review cases).
		assert_eq!(singularize("cases"), "case");
		assert_eq!(singularize("sizes"), "size");
		assert_eq!(singularize("cookies"), "cookie");
		// Irregular plurals the crate knows.
		assert_eq!(singularize("children"), "child");
		assert_eq!(singularize("indices"), "index");
		// Only the final word segment changes.
		assert_eq!(singularize("type_arguments"), "type_argument");
		// Already-singular / non-plural names are left alone.
		assert_eq!(singularize("child"), "child");
		assert_eq!(singularize("class"), "class");
		assert_eq!(singularize("status"), "status");
	}
}
