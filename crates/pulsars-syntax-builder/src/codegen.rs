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
use sha2::{Digest, Sha256};

use std::collections::HashMap;
use std::fmt::Write as _;

use crate::{
	compile::mode_layout, Cardinality, Language, LanguageError, ParseTable, Role, RoleTarget,
};

const SYNTAX_SCHEMA_DOMAIN: &[u8] = b"pulsars-syntax/schema/v1";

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
	///
	/// Compiles via [`compile_forking`](Self::compile_forking), so a grammar that is
	/// not LL(1) is generated the same way as one that is. That costs nothing when the
	/// grammar *is* LL(1): the two compilers emit byte-identical tables in that case,
	/// because retaining conflicts is a no-op when there are none, and the parser only
	/// forks where a table cell holds more than one production.
	///
	/// It does mean an accidental ambiguity is generated rather than rejected. Use
	/// [`generate_strict`](Self::generate_strict) to fail instead, or
	/// [`is_ll1`](Self::is_ll1) to assert it in a test.
	pub fn generate(&self) -> Result<String, LanguageError> {
		self.generate_with(self.compile_forking()?)
	}

	/// Like [`generate`](Self::generate), but **fails** when the grammar is not LL(1),
	/// for a language that is meant to stay deterministic.
	///
	/// The generated code is identical whenever this succeeds — an LL(1) grammar
	/// compiles to the same table either way — so the only difference is the rejection.
	/// The error is the specific conflict from [`compile`](Self::compile) (which
	/// productions collide, on which token), not a bare "not LL(1)": the point of
	/// opting into strictness is to be told what broke it.
	pub fn generate_strict(&self) -> Result<String, LanguageError> {
		self.generate_with(self.compile()?)
	}

	/// Returns the canonical fingerprint embedded in generated syntax source.
	///
	/// The fingerprint describes the generated typed syntax surface: node,
	/// category, token, and role identities plus the exact Rust identifiers used
	/// to expose them. It is independent of grammar discovery order where order
	/// is not semantically observable.
	#[must_use]
	pub fn syntax_schema_fingerprint(&self) -> [u8; 32] {
		syntax_schema_fingerprint(self)
	}

	fn generate_with(&self, table: ParseTable) -> Result<String, LanguageError> {
		let table_bytes = table.serialize();
		let schema_fingerprint = syntax_schema_fingerprint(self);
		let schema_bytes = schema_fingerprint.iter();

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
		let mut breaking_arms = Vec::new();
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
				start_anchored_arms.push(quote! { #token::#variant });
			}
			if terminal.is_trivia() {
				trivia_arms.push(quote! { #token::#variant });
			}
			if terminal.is_breaking() {
				breaking_arms.push(quote! { #token::#variant });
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

		// Public grammar metadata for declarative consumers (lowering, IDE indexing,
		// schema validation). It deliberately contains names and cardinalities, not
		// generated enum discriminants, so it remains portable source data.
		let categories = self.categories();
		let category_names: std::collections::HashSet<&str> =
			categories.iter().map(|(name, _)| name.as_str()).collect();
		let role_map: HashMap<&str, &Vec<crate::Role>> = self
			.roles
			.iter()
			.map(|(name, roles)| (name.as_str(), roles))
			.collect();
		let node_metadata = self.rules().iter().map(|rule| {
			let name = rule.name();
			let roles = role_map
				.get(name)
				.into_iter()
				.flat_map(|roles| roles.iter())
				.map(|role| {
					let role_name = role.name.as_str();
					let cardinality = match role.cardinality {
						Cardinality::One => quote! { ::pulsars_syntax::SyntaxCardinality::One },
						Cardinality::Optional => {
							quote! { ::pulsars_syntax::SyntaxCardinality::Optional }
						}
						Cardinality::Many => quote! { ::pulsars_syntax::SyntaxCardinality::Many },
					};
					let target = match &role.target {
						RoleTarget::Rule(target) if category_names.contains(target.as_str()) => {
							quote! { ::pulsars_syntax::SyntaxRoleTarget::Category(#target) }
						}
						RoleTarget::Rule(target) => {
							quote! { ::pulsars_syntax::SyntaxRoleTarget::Node(#target) }
						}
						RoleTarget::Terminal(target) => {
							quote! { ::pulsars_syntax::SyntaxRoleTarget::Token(#target) }
						}
						RoleTarget::AnyToken => {
							quote! { ::pulsars_syntax::SyntaxRoleTarget::AnyToken }
						}
					};
					quote! {
						::pulsars_syntax::SyntaxRoleSchema {
							name: #role_name,
							target: #target,
							cardinality: #cardinality,
						}
					}
				});
			quote! {
				::pulsars_syntax::SyntaxNodeSchema {
					name: #name,
					roles: &[#(#roles,)*],
				}
			}
		});
		let token_metadata = terminals.iter().map(|terminal| {
			let name = terminal.name();
			let trivia = terminal.is_trivia();
			quote! {
				::pulsars_syntax::SyntaxTokenSchema {
					name: #name,
					trivia: #trivia,
				}
			}
		});
		let category_metadata = categories.iter().map(|(name, members)| {
			quote! {
				::pulsars_syntax::SyntaxCategorySchema {
					name: #name,
					members: &[#(#members,)*],
				}
			}
		});
		let language_name = self.name();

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
		// (`anchored_start`); otherwise the trait default (false) stands.
		let is_start_anchored_fn = if start_anchored_arms.is_empty() {
			quote! {}
		} else {
			quote! {
				fn is_start_anchored(&self) -> bool {
					::core::matches!(self, #(#start_anchored_arms)|*)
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
					::core::matches!(self, #(#trivia_arms)|*)
				}
			}
		};

		// Override `is_breaking` only when the language declares a breaking trivia terminal
		// (`Terminal::breaking`); otherwise the trait default (false) stands.
		let is_breaking_fn = if breaking_arms.is_empty() {
			quote! {}
		} else {
			quote! {
				fn is_breaking(&self) -> bool {
					::core::matches!(self, #(#breaking_arms)|*)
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

			/// Static grammar metadata used by schema-checked declarative lowering.
			pub static SYNTAX_SCHEMA: ::pulsars_syntax::SyntaxSchema =
				::pulsars_syntax::SyntaxSchema {
					language: #language_name,
					nodes: &[#(#node_metadata,)*],
					tokens: &[#(#token_metadata,)*],
					categories: &[#(#category_metadata,)*],
				};

			/// Canonical fingerprint of the generated syntax and role schema.
			pub const SYNTAX_SCHEMA_FINGERPRINT: ::pulsars_syntax::SyntaxSchemaFingerprint =
				::pulsars_syntax::SyntaxSchemaFingerprint::new([#(#schema_bytes),*]);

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
				#is_breaking_fn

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

fn syntax_schema_fingerprint(language: &Language) -> [u8; 32] {
	struct Encoder(Sha256);

	impl Encoder {
		fn bytes(&mut self, value: &[u8]) {
			self.0.update((value.len() as u64).to_le_bytes());
			self.0.update(value);
		}

		fn text(&mut self, value: &str) {
			self.bytes(value.as_bytes());
		}

		fn optional_text(&mut self, value: Option<&str>) {
			match value {
				Some(value) => {
					self.u8(1);
					self.text(value);
				}
				None => self.u8(0),
			}
		}

		fn u8(&mut self, value: u8) {
			self.0.update([value]);
		}

		fn u64(&mut self, value: u64) {
			self.0.update(value.to_le_bytes());
		}
	}

	let mut encoder = Encoder(Sha256::new());
	encoder.bytes(SYNTAX_SCHEMA_DOMAIN);
	encoder.text(language.name());

	let root = language.rules().first().map_or("", |rule| rule.name());
	encoder.text(root);
	encoder.text(&pascal_case(root));

	let mut terminals = language.terminals().iter().collect::<Vec<_>>();
	terminals.sort_by(|left, right| (left.name(), left.value()).cmp(&(right.name(), right.value())));
	encoder.u64(terminals.len() as u64);
	for terminal in terminals {
		encoder.text(terminal.name());
		encoder.text(&pascal_case(terminal.name()));
		encoder.text(terminal.value());
		encoder.u8(u8::from(terminal.is_trivia()));
		encoder.u8(u8::from(terminal.is_exact()));
		encoder.u8(u8::from(terminal.is_start_anchored()));
		encoder.u8(u8::from(terminal.is_breaking()));
		encoder.optional_text(terminal.contextual_fallback());
		encoder.optional_text(terminal.member_fallback());

		let mut modes = terminal
			.modes()
			.iter()
			.map(String::as_str)
			.collect::<Vec<_>>();
		modes.sort_unstable();
		encoder.u64(modes.len() as u64);
		for mode in modes {
			encoder.text(mode);
		}

		encoder.u64(terminal.forbidden_following().len() as u64);
		for &(low, high) in terminal.forbidden_following() {
			encoder.u8(low);
			encoder.u8(high);
		}
	}

	let role_map = language
		.roles()
		.into_iter()
		.collect::<HashMap<String, Vec<Role>>>();
	let mut rules = language.rules().iter().collect::<Vec<_>>();
	rules.sort_by(|left, right| left.name().cmp(right.name()));
	encoder.u64(rules.len() as u64);
	for rule in rules {
		encoder.text(rule.name());
		encoder.text(&pascal_case(rule.name()));
		let roles = role_map.get(rule.name()).map_or(&[][..], Vec::as_slice);
		encoder.u64(roles.len() as u64);
		// Role order is observable when two roles select the same target: it
		// determines each singular role's ordinal and a following Many offset.
		for role in roles {
			encoder.text(&role.name);
			encoder.text(&format!(
				"{}{}",
				pascal_case(rule.name()),
				pascal_case(&role.name)
			));
			encoder.u8(match role.cardinality {
				Cardinality::One => 1,
				Cardinality::Optional => 2,
				Cardinality::Many => 3,
			});
			match &role.target {
				RoleTarget::Rule(target) => {
					encoder.u8(1);
					encoder.text(target);
					encoder.text(&pascal_case(target));
				}
				RoleTarget::Terminal(target) => {
					encoder.u8(2);
					encoder.text(target);
				}
				RoleTarget::AnyToken => encoder.u8(3),
			}
		}
	}

	let mut categories = language.categories();
	categories.sort_by(|left, right| left.0.cmp(&right.0));
	encoder.u64(categories.len() as u64);
	for (name, members) in categories {
		encoder.text(&name);
		encoder.text(&pascal_case(&name));
		encoder.u64(members.len() as u64);
		for member in members {
			encoder.text(&member);
			encoder.text(&pascal_case(&member));
		}
	}

	encoder.0.finalize().into()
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
			// pattern (`function`) would prune the identifier branch, leaving `functions`
			// to lex as `function` + `s`. The reader's longest-match loop then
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
/// rehydrates the baked, gzip-compressed DFA into a `u32`-aligned byte buffer and
/// validates it with `DFA::from_bytes`, plus a `to_kind` mapping the DFA pattern
/// id to the token variant.
fn token_mode_impl(
	mode_ident: &Ident,
	lang: &Ident,
	dfa: &Dfa,
	to_kind_arms: &[TokenStream],
) -> TokenStream {
	let compressed = &dfa.compressed;
	let compressed_len = dfa.compressed.len();
	let decompressed_len = dfa.decompressed_len;
	let word_count = decompressed_len.div_ceil(4);

	// A mode with no terminals (every terminal lives in other modes) has no pattern ids, so the
	// body is just the fallthrough — emit it directly rather than a single-arm `match`.
	let to_kind_body = if to_kind_arms.is_empty() {
		quote! {
			let _ = value;
			::core::unreachable!("unknown DFA pattern id")
		}
	} else {
		quote! {
			match value {
				#(#to_kind_arms,)*
				_ => ::core::unreachable!("unknown DFA pattern id"),
			}
		}
	};

	quote! {
		pub struct #mode_ident;

		impl ::pulsars_syntax::TokenMode for #mode_ident {
			type Language = #lang;

			fn dfa(
			) -> &'static ::pulsars_syntax::__reexported::regex_automata::dfa::dense::DFA<&'static [u32]> {
				static COMPRESSED: [u8; #compressed_len] = [#(#compressed,)*];
				static WORDS: ::std::sync::LazyLock<::std::vec::Vec<u32>> =
					::std::sync::LazyLock::new(|| {
						use ::std::io::Write;
						let mut decoder =
							::pulsars_syntax::__reexported::flate2::write::GzDecoder::new(
								::std::vec::Vec::with_capacity(#decompressed_len),
							);
						decoder.write_all(&COMPRESSED).unwrap();
						let bytes = decoder.finish().unwrap();
						let mut words = ::std::vec![0u32; #word_count];
						for (chunk, word) in bytes.chunks(4).zip(words.iter_mut()) {
							let mut buf = [0u8; 4];
							buf[..chunk.len()].copy_from_slice(chunk);
							*word = u32::from_ne_bytes(buf);
						}
						words
					});
				static DFA: ::std::sync::LazyLock<
					::pulsars_syntax::__reexported::regex_automata::dfa::dense::DFA<&'static [u32]>,
				> = ::std::sync::LazyLock::new(|| {
					let bytes: &'static [u8] =
						::pulsars_syntax::__reexported::bytemuck::cast_slice(&WORDS[..]);
					::pulsars_syntax::__reexported::regex_automata::dfa::dense::DFA::from_bytes(
						&bytes[..#decompressed_len],
					)
					.unwrap()
					.0
				});

				&DFA
			}

			fn to_kind(value: u32) -> <Self::Language as ::pulsars_syntax::Language>::TokenKind {
				#to_kind_body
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
	/// Generate the **typed Rust `ast` layer**: a newtype per syntax kind
	/// backed by a shared [`SyntaxEditor`](pulsars_syntax::SyntaxEditor) handle (stable across edits), plus role
	/// accessors and *mutators* (from `named()` captures).
	///
	/// Reads resolve children by kind: `Option<T>` for a single/optional role, an
	/// `impl Iterator<Item = T>` for a `Many` role, `Option<String>` for a token
	/// role. Mutators delegate to the editor: `set_<role>` replaces a node in place
	/// (Optional roles also get `clear_<role>`), and a `Many` role yields
	/// `push_<role>` / `insert_<role>` / `remove_<role>`. Because every newtype holds
	/// a `Handle` into one shared [`SharedEditor`](pulsars_syntax::SharedEditor), a read taken
	/// before an edit still names the right node afterwards (path rebasing in the editor).
	///
	/// Emitted to `OUT_DIR` and `include!`d into a `pub mod ast` of the language
	/// crate; it references the crate's generated `Language` impl (and its free
	/// `table`/`token_id`/`rule_kind` fns) as `super::{Prefix}`.
	pub fn generate_ast(&self) -> String {
		let prefix = pascal_case(self.name());
		let language = self.name();
		// Trivia kind names — so the operator-token accessor skips whitespace/comments
		// interleaved as token children and lands on the real operator.
		let (trivia_parameter, trivia_match) = {
			let arms = self
				.terminals()
				.iter()
				.filter(|t| t.is_trivia())
				.map(|t| format!("{:?}", t.name()))
				.collect::<Vec<_>>();
			if arms.is_empty() {
				("_kind", "false".to_owned())
			} else {
				("kind", format!("matches!(kind, {})", arms.join(" | ")))
			}
		};
		let roles = self.roles();
		let role_map: HashMap<&str, &Vec<crate::Role>> =
			roles.iter().map(|(n, r)| (n.as_str(), r)).collect();
		let mut canonical_roles = roles
			.iter()
			.flat_map(|(owner, roles)| roles.iter().map(move |role| (owner, role)))
			.collect::<Vec<_>>();
		canonical_roles.sort_by(|(left_owner, left_role), (right_owner, right_role)| {
			(left_owner.as_str(), left_role.name.as_str())
				.cmp(&(right_owner.as_str(), right_role.name.as_str()))
		});
		let syntax_role_enum = if canonical_roles.is_empty() {
			"/// This grammar defines no named syntax roles.\n\
			 #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]\n\
			 pub enum SyntaxRole {}\n\
			 impl SyntaxRole {\n\
			 \t/// Returns this role's erased runtime identity.\n\
			 \t#[must_use]\n\
			 \tpub const fn id(self) -> ::pulsars_syntax::SyntaxRoleId { match self {} }\n\
			 \t/// Decodes a schema-scoped runtime identity.\n\
			 \t#[must_use]\n\
			 \tpub const fn from_id(_id: ::pulsars_syntax::SyntaxRoleId) -> Option<Self> { None }\n\
			 \t/// Returns the grammar-defined role name.\n\
			 \t#[must_use]\n\
			 \tpub const fn name(self) -> &'static str { match self {} }\n\
			 \t/// Returns the grammar-defined owner name.\n\
			 \t#[must_use]\n\
			 \tpub const fn owner(self) -> &'static str { match self {} }\n\
			 }\n\n"
				.to_owned()
		} else {
			let variants = canonical_roles
				.iter()
				.enumerate()
				.map(|(index, (owner, role))| {
					format!(
						"\t{}{} = {index},",
						pascal_case(owner),
						pascal_case(&role.name)
					)
				})
				.collect::<Vec<_>>()
				.join("\n");
			let names = canonical_roles
				.iter()
				.map(|(owner, role)| {
					let marker = format!("{}{}", pascal_case(owner), pascal_case(&role.name));
					format!("Self::{marker} => {:?}", role.name)
				})
				.collect::<Vec<_>>()
				.join(", ");
			let owners = canonical_roles
				.iter()
				.map(|(owner, role)| {
					let marker = format!("{}{}", pascal_case(owner), pascal_case(&role.name));
					format!("Self::{marker} => {owner:?}")
				})
				.collect::<Vec<_>>()
				.join(", ");
			let from_ids = canonical_roles
				.iter()
				.enumerate()
				.map(|(index, (owner, role))| {
					let marker = format!("{}{}", pascal_case(owner), pascal_case(&role.name));
					format!("{index} => Some(Self::{marker})")
				})
				.collect::<Vec<_>>()
				.join(", ");
			format!(
				"/// Canonical schema-scoped identity of a generated syntax role.\n\
				 #[repr(u32)]\n\
				 #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]\n\
				 pub enum SyntaxRole {{\n{variants}\n}}\n\
				 impl SyntaxRole {{\n\
				 \t/// Returns this role's erased runtime identity.\n\
				 \t#[must_use]\n\
				 \tpub const fn id(self) -> ::pulsars_syntax::SyntaxRoleId {{\n\
				 \t\t::pulsars_syntax::SyntaxRoleId::new(self as u32)\n\
				 \t}}\n\
				 \t/// Decodes a schema-scoped runtime identity.\n\
				 \t#[must_use]\n\
				 \tpub const fn from_id(id: ::pulsars_syntax::SyntaxRoleId) -> Option<Self> {{\n\
				 \t\tmatch id.get() {{ {from_ids}, _ => None }}\n\
				 \t}}\n\
				 \t/// Returns the grammar-defined role name.\n\
				 \t#[must_use]\n\
				 \tpub const fn name(self) -> &'static str {{ match self {{ {names} }} }}\n\
				 \t/// Returns the grammar-defined owner name.\n\
				 \t#[must_use]\n\
				 \tpub const fn owner(self) -> &'static str {{ match self {{ {owners} }} }}\n\
				 }}\n\n"
			)
		};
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
		let cast_relations = category_cast_relations(&categories)
			.into_iter()
			.map(|(source, target)| {
				format!(
					"\nimpl ::pulsars_syntax::AstCastFrom<{}> for {} {{}}\n",
					pascal_case(&source),
					pascal_case(&target),
				)
			})
			.collect::<String>();

		let mut body = String::new();
		let mut role_markers = String::new();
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
				 impl ::pulsars_syntax::AstNode for {ty} {{\n\
				 \ttype Language = super::{prefix};\n\
				 \ttype Kind = Kind;\n\
				 \ttype Editor = Editor;\n\
				 \tconst AST_TYPE: ::pulsars_syntax::AstTypeId = ::pulsars_syntax::AstTypeId::new({language:?}, {name:?});\n\
				 \tconst RUST_NAME: &'static str = {ty:?};\n\
				 \tfn matches_kind(kind: Kind) -> bool {{ kind == super::{prefix}Syntax::{ty} }}\n\
				 \tfn cast(editor: &Editor, handle: Handle) -> Option<Self> {{\n\
				 \t\tlet matches = editor.borrow().syntax_kind(handle) == Some(super::{prefix}Syntax::{ty});\n\
				 \t\tmatches.then(|| Self {{ editor: editor.clone(), handle }})\n\t}}\n\
				 \tfn handle(&self) -> Handle {{ self.handle }}\n\
				 \tfn editor(&self) -> &Editor {{ &self.editor }}\n\
				 \tfn syntax(&self) -> Option<::pulsars_syntax::Syntax<Self::Language>> {{\n\
				 \t\tlet editor = self.editor.borrow();\n\
				 \t\tlet cursor = editor.resolve(self.handle)?;\n\
				 \t\tmatch cursor.green() {{\n\
				 \t\t\tNode::Syntax(syntax) => Some(syntax.clone()),\n\
				 \t\t\tNode::Token(_) => None,\n\
				 \t\t}}\n\
				 \t}}\n}}\n\
				 impl {ty} {{\n\
				 \t/// Parse `source` as this kind's rule into a fresh standalone node — the\n\
				 \t/// way to build a typed value for a `set_*`/`push_*`/`insert_*` mutator.\n\
				 \tpub fn parse(source: &str) -> Option<Self> {{ parse_as(rule_of_kind({name:?})?, source) }}\n}}\n"
			);

			let Some(rule_roles) = role_map.get(name) else {
				continue;
			};
			if rule_roles.is_empty() {
				continue;
			}
			let role_trait = format!("{ty}Roles");
			let mut role_bounds = Vec::new();
			let mut role_methods = String::new();
			let mut role_impls = String::new();
			let _ = writeln!(body, "impl {ty} {{");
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
				let marker = format!("{ty}{}", pascal_case(&role.name));
				let cardinality = match role.cardinality {
					Cardinality::One => "::pulsars_syntax::One",
					Cardinality::Optional => "::pulsars_syntax::Optional",
					Cardinality::Many => "::pulsars_syntax::Many",
				};
				let target = match &role.target {
					RoleTarget::Rule(target) => format!(
						"::pulsars_syntax::NodeRoleTarget<super::{}>",
						pascal_case(target)
					),
					RoleTarget::Terminal(_) | RoleTarget::AnyToken => {
						"::pulsars_syntax::TokenRoleTarget".to_owned()
					}
				};
				let _ = write!(
					role_markers,
					"\tpub enum {marker} {{}}\n\
					 \timpl ::pulsars_syntax::AstRole for {marker} {{\n\
					 \t\ttype Owner = super::{ty};\n\
					 \t\ttype Target = {target};\n\
					 \t\ttype Cardinality = {cardinality};\n\
					 \t\tconst NAME: &'static str = {role_name:?};\n\
					 \t\tconst RUST_NAME: &'static str = {marker:?};\n\
					 \t\tconst ID: ::pulsars_syntax::SyntaxRoleId = super::SyntaxRole::{marker}.id();\n\
					 \t}}\n",
					role_name = role.name
				);
				let bound = format!("::pulsars_syntax::RoleSource<roles::{marker}>");
				role_bounds.push(bound.clone());
				let _ = write!(
					role_methods,
					"\tfn {accessor}(&self) -> <Self as {bound}>::Output {{\n\
					 \t\t<Self as {bound}>::role(self)\n\
					 \t}}\n"
				);
				match &role.target {
					RoleTarget::Rule(target) => {
						let tty = pascal_case(target);
						if role.cardinality == Cardinality::Many {
							// A `Many` role sharing its target with earlier single roles (e.g.
							// `call`'s `callee` then `argument`, both `Expr`) must skip the
							// children those single roles already claim.
							let offset = *ordinal.get(&format!("rule:{tty}")).unwrap_or(&0);
							// Likewise `at + 0` trips `clippy::identity_op`.
							let shift = if offset == 0 {
								String::new()
							} else {
								format!(" + {offset}")
							};
							// The single-item mutators name one element, so they use the role's
							// singular: a `commands` role yields `push_command` (heuristic), or the
							// author's explicit item name from `named_as`.
							let one = mutator_base(role);
							let _ = write!(
								body,
								"\tpub fn {accessor}(&self) -> impl Iterator<Item = {tty}> {{ {role_trait}::{accessor}(self) }}\n\
								 \tpub fn push_{one}(&self, value: &{tty}) -> bool {{\n\
								 \t\tlet Some(green) = green_of(value) else {{ return false; }};\n\
								 \t\tlet count = self.editor.borrow().child_count(self.handle).unwrap_or(0);\n\
								 \t\tself.editor.borrow_mut().insert_child_node(self.handle, count.saturating_sub(1), green).is_some()\n\t}}\n\
								 \tpub fn insert_{one}(&self, at: usize, value: &{tty}) -> bool {{\n\
								 \t\tlet Some(green) = green_of(value) else {{ return false; }};\n\
								 \t\tlet index = nth_child_index::<{tty}>(&self.editor, self.handle, at{shift})\n\
								 \t\t\t.unwrap_or_else(|| self.editor.borrow().child_count(self.handle).unwrap_or(1).saturating_sub(1));\n\
								 \t\tself.editor.borrow_mut().insert_child_node(self.handle, index, green).is_some()\n\t}}\n\
								 \tpub fn remove_{one}(&self, at: usize) -> bool {{\n\
								 \t\tmatch nth_child_index::<{tty}>(&self.editor, self.handle, at{shift}) {{\n\
								 \t\t\tSome(index) => self.editor.borrow_mut().remove_child(self.handle, index),\n\
								 \t\t\tNone => false,\n\t\t}}\n\t}}\n"
							);
							let _ = write!(
								role_impls,
								"\nimpl ::pulsars_syntax::RoleSource<roles::{marker}> for {ty} {{\n\
								 \ttype Output = AstChildren<{tty}>;\n\
								 \tfn role(&self) -> Self::Output {{ children(&self.editor, self.handle, {offset}) }}\n\
								 }}\n"
							);
						} else {
							let n = ordinal.entry(format!("rule:{tty}")).or_insert(0);
							let idx = *n;
							*n += 1;
							let _ = write!(
								body,
								"\tpub fn {accessor}(&self) -> Option<{tty}> {{ {role_trait}::{accessor}(self) }}\n\
								 \tpub fn set_{raw}(&self, value: &{tty}) -> bool {{\n\
								 \t\tlet Some(green) = green_of(value) else {{ return false; }};\n\
								 \t\tmatch self.{accessor}() {{\n\
								 \t\t\tSome(node) => self.editor.borrow_mut().replace_with_node(node.handle(), green),\n\
								 \t\t\tNone => false,\n\t\t}}\n\t}}\n"
							);
							if role.cardinality == Cardinality::Optional {
								let _ = writeln!(
									body,
									"\tpub fn clear_{raw}(&self) -> bool {{ clear_optional::<{tty}>(&self.editor, self.handle, {idx}) }}"
								);
							}
							let _ = write!(
								role_impls,
								"\nimpl ::pulsars_syntax::RoleSource<roles::{marker}> for {ty} {{\n\
								 \ttype Output = Option<{tty}>;\n\
								 \tfn role(&self) -> Self::Output {{ nth_child(&self.editor, self.handle, {idx}) }}\n\
								 }}\n"
							);
						}
					}
					RoleTarget::Terminal(kind) => {
						if role.cardinality == Cardinality::Many {
							let _ = writeln!(
								body,
								"\tpub fn {accessor}(&self) -> impl Iterator<Item = String> {{ {role_trait}::{accessor}(self) }}"
							);
							let _ = write!(
								role_impls,
								"\nimpl ::pulsars_syntax::RoleSource<roles::{marker}> for {ty} {{\n\
								 \ttype Output = std::vec::IntoIter<String>;\n\
								 \tfn role(&self) -> Self::Output {{ all_tokens(&self.editor, self.handle, {kind:?}).into_iter() }}\n\
								 }}\n"
							);
						} else {
							let n = ordinal.entry(format!("tok:{kind}")).or_insert(0);
							let idx = *n;
							*n += 1;
							let _ = write!(
								body,
								"\tpub fn {accessor}(&self) -> Option<String> {{ {role_trait}::{accessor}(self) }}\n\
								 \tpub fn set_{raw}(&self, text: &str) -> bool {{\n\
								 \t\tmatch nth_token_handle(&self.editor, self.handle, {kind:?}, {idx}) {{\n\
								 \t\t\tSome(h) => self.editor.borrow_mut().set_token_text(h, text),\n\
								 \t\t\tNone => false,\n\t\t}}\n\t}}\n"
							);
							let _ = write!(
								role_impls,
								"\nimpl ::pulsars_syntax::RoleSource<roles::{marker}> for {ty} {{\n\
								 \ttype Output = Option<String>;\n\
								 \tfn role(&self) -> Self::Output {{ nth_token(&self.editor, self.handle, {kind:?}, {idx}) }}\n\
								 }}\n"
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
							"\tpub fn {accessor}(&self) -> Option<String> {{ {role_trait}::{accessor}(self) }}\n\
							 \tpub fn set_{raw}(&self, text: &str) -> bool {{\n\
							 \t\tmatch nth_any_token_handle(&self.editor, self.handle, {idx}) {{\n\
							 \t\t\tSome(h) => self.editor.borrow_mut().set_token_text(h, text),\n\
							 \t\t\tNone => false,\n\t\t}}\n\t}}\n"
						);
						let _ = write!(
							role_impls,
							"\nimpl ::pulsars_syntax::RoleSource<roles::{marker}> for {ty} {{\n\
							 \ttype Output = Option<String>;\n\
							 \tfn role(&self) -> Self::Output {{ nth_any_token(&self.editor, self.handle, {idx}) }}\n\
							 }}\n"
						);
					}
				}
			}
			let _ = writeln!(body, "}}");
			body.push_str(&role_impls);
			let bounds = role_bounds.join(" + ");
			let _ = write!(
				body,
				"\npub trait {role_trait}: {bounds} {{\n{role_methods}}}\n\
				 impl<Source> {role_trait} for Source where Source: {bounds} {{}}\n"
			);
		}
		if !role_markers.is_empty() {
			let _ = write!(
				body,
				"\n#[doc(hidden)]\npub mod roles {{\n{role_markers}}}\n"
			);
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
			let syntax_arms = members
				.iter()
				.map(|m| format!("Self::{0}(n) => n.syntax()", pascal_case(m)))
				.collect::<Vec<_>>()
				.join(", ");
			let _ = write!(
				body,
				"\n#[derive(Clone)]\npub enum {ty} {{\n{variants}\n}}\n\
				 impl ::pulsars_syntax::AstNode for {ty} {{\n\
				 \ttype Language = super::{prefix};\n\
				 \ttype Kind = Kind;\n\
				 \ttype Editor = Editor;\n\
				 \tconst AST_TYPE: ::pulsars_syntax::AstTypeId = ::pulsars_syntax::AstTypeId::new({language:?}, {category:?});\n\
				 \tconst RUST_NAME: &'static str = {ty:?};\n\
				 \tfn matches_kind(kind: Kind) -> bool {{ {matches} }}\n\
				 \tfn cast(editor: &Editor, handle: Handle) -> Option<Self> {{\n{casts}\n\t\tNone\n\t}}\n\
				 \tfn handle(&self) -> Handle {{ match self {{ {handle_arms} }} }}\n\
				 \tfn editor(&self) -> &Editor {{ match self {{ {editor_arms} }} }}\n\
				 \tfn syntax(&self) -> Option<::pulsars_syntax::Syntax<Self::Language>> {{\n\
				 \t\tmatch self {{ {syntax_arms} }}\n\
				 \t}}\n}}\n\
				 impl {ty} {{\n\
				 \t/// Parse `source` as this category's (Pratt) rule into a fresh node.\n\
				 \tpub fn parse(source: &str) -> Option<Self> {{ parse_as(rule_of_kind_any({category:?})?, source) }}\n}}\n"
			);
		}
		body.push_str(&cast_relations);

		let mut location_collectors = String::new();
		for rule in self.rules() {
			let name = rule.name();
			if category_set.contains(name) {
				continue;
			}
			let ty = pascal_case(name);
			let collector = location_collector(name);
			let mut statements = String::new();
			let mut ordinal = HashMap::<String, usize>::new();
			if let Some(rule_roles) = role_map.get(name) {
				for role in rule_roles.iter() {
					let marker = format!("{ty}{}", pascal_case(&role.name));
					let id = format!("<roles::{marker} as ::pulsars_syntax::AstRole>::ID");
					let boundary = format!("__pulsars_boundary_{marker}");
					if role.cardinality != Cardinality::Many {
						let _ = write!(
							statements,
							"\tlet {boundary} = role_boundary(&node.editor, node.handle, {id});\n\
							 \tif let Some(range) = &{boundary} {{\n\
							 \t\tinsertions.push((::pulsars_syntax::SyntaxInsertion::new(anchor.clone(), {id}, 0), range.start..range.start));\n\
							 \t}}\n"
						);
					}
					match &role.target {
						RoleTarget::Rule(target) => {
							let target_ty = pascal_case(target);
							let target_collector = location_collector(target);
							if role.cardinality == Cardinality::Many {
								let offset = *ordinal.get(&format!("rule:{target_ty}")).unwrap_or(&0);
								let _ = write!(
									statements,
									 "\tlet __pulsars_len = matching_indices::<{target_ty}>(&node.editor, node.handle).len().saturating_sub({offset});\n\
									 \tlet {boundary} = role_boundary(&node.editor, node.handle, {id});\n\
									 \tif let Some(range) = &{boundary} {{\n\
									 \t\tinsertions.push((::pulsars_syntax::SyntaxInsertion::new(anchor.clone(), {id}, 0), range.start..range.start));\n\
									 \t}}\n"
								);
								let _ = write!(
										statements,
										"\tfor (index, child) in children::<{target_ty}>(&node.editor, node.handle, {offset}).enumerate() {{\n\
										 \t\tlet index = u32::try_from(index).expect(\"syntax role index exceeds u32\");\n\
										 \t\tlet child_anchor = anchor.child({id}, index);\n\
										 \t\t{target_collector}(&child, &child_anchor, entries, insertions);\n\
										 \t}}\n"
									);
								let _ = write!(
									statements,
									"\tif __pulsars_len > 0 && let Some(range) = &{boundary} {{\n\
									 \tlet len = u32::try_from(__pulsars_len).expect(\"syntax role length exceeds u32\");\n\
									 \tinsertions.push((::pulsars_syntax::SyntaxInsertion::new(anchor.clone(), {id}, len), range.end..range.end));\n\
									 \t}}\n"
								);
							} else {
								let count = ordinal.entry(format!("rule:{target_ty}")).or_insert(0);
								let index = *count;
								*count += 1;
								let _ = write!(
										statements,
										"\tif let Some(child) = nth_child::<{target_ty}>(&node.editor, node.handle, {index}) {{\n\
										 \t\tlet child_anchor = anchor.child({id}, 0);\n\
										 \t\t{target_collector}(&child, &child_anchor, entries, insertions);\n\
										 \t}}\n"
									);
							}
						}
						RoleTarget::Terminal(kind) => {
							if role.cardinality == Cardinality::Many {
								let offset = *ordinal.get(&format!("tok:{kind}")).unwrap_or(&0);
								let spans = if offset == 0 {
									"__pulsars_spans.into_iter()".to_owned()
								} else {
									format!("__pulsars_spans.into_iter().skip({offset})")
								};
								let _ = write!(
									statements,
									 "\tlet __pulsars_spans = token_spans(&node.editor, node.handle, {kind:?});\n\
									 \tlet __pulsars_len = __pulsars_spans.len().saturating_sub({offset});\n\
									 \tlet {boundary} = role_boundary(&node.editor, node.handle, {id});\n\
									 \tif let Some(range) = &{boundary} {{\n\
									 \t\tinsertions.push((::pulsars_syntax::SyntaxInsertion::new(anchor.clone(), {id}, 0), range.start..range.start));\n\
									 \t}}\n"
								);
								let _ = write!(
									statements,
									"\tfor (index, range) in {spans}.enumerate() {{\n\
										 \t\tlet index = u32::try_from(index).expect(\"syntax role index exceeds u32\");\n\
										 \t\tentries.push((anchor.child({id}, index), range));\n\
										 \t}}\n"
								);
								let _ = write!(
									statements,
									"\tif __pulsars_len > 0 && let Some(range) = &{boundary} {{\n\
									 \tlet len = u32::try_from(__pulsars_len).expect(\"syntax role length exceeds u32\");\n\
									 \tinsertions.push((::pulsars_syntax::SyntaxInsertion::new(anchor.clone(), {id}, len), range.end..range.end));\n\
									 \t}}\n"
								);
							} else {
								let count = ordinal.entry(format!("tok:{kind}")).or_insert(0);
								let index = *count;
								*count += 1;
								let _ = write!(
										statements,
										"\tif let Some(range) = nth_token_span(&node.editor, node.handle, {kind:?}, {index}) {{\n\
										 \t\tentries.push((anchor.child({id}, 0), range));\n\
										 \t}}\n"
									);
							}
						}
						RoleTarget::AnyToken => {
							let count = ordinal.entry("anytoken".to_owned()).or_insert(0);
							let index = *count;
							*count += 1;
							let _ = write!(
									statements,
									"\tif let Some(range) = nth_any_token_span(&node.editor, node.handle, {index}) {{\n\
									 \t\tentries.push((anchor.child({id}, 0), range));\n\
									 \t}}\n"
								);
						}
					}
				}
			}
			let _ = write!(
					location_collectors,
					"\n#[allow(clippy::ptr_arg, dead_code, non_snake_case, unused_variables)]\n\
						 fn {collector}(node: &{ty}, anchor: &::pulsars_syntax::SyntaxAnchor, entries: &mut Vec<(::pulsars_syntax::SyntaxAnchor, std::ops::Range<usize>)>, insertions: &mut Vec<(::pulsars_syntax::SyntaxInsertion, std::ops::Range<usize>)>) {{\n\
					 \tlet Some((start, end)) = node.editor.borrow().span(node.handle) else {{ return; }};\n\
					 \tentries.push((anchor.clone(), start..end));\n\
					 {statements}}}\n"
				);
		}

		for (category, members) in &categories {
			let ty = pascal_case(category);
			let collector = location_collector(category);
			let arms = members
				.iter()
				.map(|member| {
					let variant = pascal_case(member);
					let member_collector = location_collector(member);
					format!(
						" {ty}::{variant}(node) => {member_collector}(node, anchor, entries, insertions),"
					)
				})
				.collect::<String>();
			let _ = write!(
					location_collectors,
					"\n#[allow(clippy::ptr_arg, dead_code, non_snake_case, unused_variables)]\n\
						 fn {collector}(node: &{ty}, anchor: &::pulsars_syntax::SyntaxAnchor, entries: &mut Vec<(::pulsars_syntax::SyntaxAnchor, std::ops::Range<usize>)>, insertions: &mut Vec<(::pulsars_syntax::SyntaxInsertion, std::ops::Range<usize>)>) {{\n\
					 \tmatch node {{{arms} }}\n\
					 }}\n"
				);
		}

		let root_collector =
			location_collector(self.rules().first().map_or("module", |rule| rule.name()));
		let _ = write!(
				location_collectors,
				"\n/// Builds an immutable current mapping from logical role anchors to source ranges.\n\
				 pub fn source_locations<SourceId>(root: &{root_ty}, source: SourceId) -> ::pulsars_syntax::SourceLocations<SourceId> {{\n\
				 \tlet anchor = ::pulsars_syntax::SyntaxAnchor::root();\n\
				 \tlet mut entries = Vec::new();\n\
				 \tlet mut insertions = Vec::new();\n\
					 \t{root_collector}(root, &anchor, &mut entries, &mut insertions);\n\
				 \t::pulsars_syntax::SourceLocations::from_entries_and_insertions(SYNTAX_SCHEMA_FINGERPRINT, source, entries, insertions)\n\
				 }}\n"
			);

		let header = format!(
			"// Generated typed AST for `{name}` — editor-backed newtypes with role\n\
			 // accessors and mutators over the type-erased tree. Stable handles survive edits.\n\
			 // Do not edit.\n\
			 use std::marker::PhantomData;\n\
			 use std::sync::LazyLock;\n\n\
			 use pulsars_syntax::{{parse_fragment_tree, Handle, Node, ParseTable, SharedEditor, SyntaxEditor, SyntaxKind}};\n\n\
			 {syntax_role_enum}\
			 /// Canonical fingerprint of the generated syntax and role schema.\n\
			 pub const SYNTAX_SCHEMA_FINGERPRINT: ::pulsars_syntax::SyntaxSchemaFingerprint =\n\
			 \tsuper::SYNTAX_SCHEMA_FINGERPRINT;\n\n\
			 /// A shared, mutable editor over one parsed tree. Every typed node holds a\n\
			 /// clone of this thread-safe owner plus a stable `Handle`, so edits through one node are\n\
			 /// visible through the others.\n\
			 pub type Editor = SharedEditor<'static, super::{prefix}>;\n\n\
			 /// The language's typed syntax-kind enum — role resolution dispatches on it.\n\
			 pub type Kind = super::{prefix}Syntax;\n\n\
			 /// The compiled parse table, built once.\n\
			 static TABLE: LazyLock<ParseTable> = LazyLock::new(super::table);\n\n\
			 pub use pulsars_syntax::AstNode;\n\n\
			 /// Lazy typed children selected from one generated `Many` role.\n\
			 pub struct AstChildren<T> {{\n\
			 \teditor: Editor,\n\
			 \tparent: Handle,\n\
			 \tindices: std::iter::Skip<std::vec::IntoIter<usize>>,\n\
			 \tmarker: PhantomData<fn() -> T>,\n\
			 }}\n\n\
			 impl<T> Iterator for AstChildren<T>\n\
			 where T: AstNode<Kind = Kind, Editor = Editor>\n\
			 {{\n\
			 \ttype Item = T;\n\
			 \tfn next(&mut self) -> Option<Self::Item> {{\n\
			 \t\tloop {{\n\
			 \t\t\tlet index = self.indices.next()?;\n\
			 \t\t\tlet Some(handle) = self.editor.borrow_mut().child(self.parent, index) else {{ continue; }};\n\
			 \t\t\tif let Some(node) = T::cast(&self.editor, handle) {{ return Some(node); }}\n\
			 \t\t}}\n\
			 \t}}\n\
			 }}\n\n\
			 /// Parse `source` as `rule` into a fresh standalone node, cast to `T`.\n\
			 #[allow(dead_code)]\n\
			 fn parse_as<T: AstNode<Kind = Kind, Editor = Editor>>(rule: usize, source: &str) -> Option<T> {{\n\
			 \tlet (tree, _diagnostics) = parse_fragment_tree::<super::{prefix}, _, _>(&TABLE, source, rule, super::token_id, super::rule_kind);\n\
			 \tlet mut editor = SyntaxEditor::from_tree(tree, &TABLE, super::token_id, super::rule_kind);\n\
			 \tlet handle = editor.root_handle();\n\
			 \tlet editor: Editor = SharedEditor::new(editor);\n\
			 \tT::cast(&editor, handle)\n}}\n\n\
			 fn root_from_node(node: Node<super::{prefix}>) -> Option<{root_ty}> {{\n\
			 \tlet mut editor = SyntaxEditor::new(node, &TABLE, super::token_id, super::rule_kind);\n\
			 \tlet root = editor.root_handle();\n\
			 \tlet editor: Editor = SharedEditor::new(editor);\n\
			 \t{root_ty}::cast(&editor, root)\n\
			 }}\n\n\
			 fn root_from_tree(tree: ::pulsars_syntax::SyntaxTree<super::{prefix}>) -> Option<{root_ty}> {{\n\
			 \tlet mut editor = SyntaxEditor::from_tree(tree, &TABLE, super::token_id, super::rule_kind);\n\
			 \tlet root = editor.root_handle();\n\
			 \tlet editor: Editor = SharedEditor::new(editor);\n\
			 \t{root_ty}::cast(&editor, root)\n\
			 }}\n\n\
			 /// Parse `source` into a typed root and retain resilient parser diagnostics.\n\
			 pub fn parse_with_diagnostics(source: &str) -> ({root_ty}, Vec<::pulsars_syntax::Diagnostic>) {{\n\
			 \tlet (tree, diagnostics) = pulsars_syntax::parse::<super::{prefix}, _, _>(&TABLE, source, super::token_id, super::rule_kind);\n\
			 \tlet root = root_from_tree(tree).expect(\"root casts to the typed root node\");\n\
			 \t(root, diagnostics)\n\
			 }}\n\n\
			 /// Parse `source` into the typed root node, discarding resilient parser diagnostics.\n\
			 pub fn parse(source: &str) -> {root_ty} {{\n\
			 \tparse_with_diagnostics(source).0\n\
			 }}\n\n\
			 /// Creates a fresh typed root editor over one immutable green snapshot.\n\
			 pub fn from_syntax(syntax: ::pulsars_syntax::Syntax<super::{prefix}>) -> Option<{root_ty}> {{\n\
			 \troot_from_node(syntax.into())\n\
			 }}\n\n\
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
			 fn green_of<T: AstNode<Kind = Kind, Editor = Editor>>(value: &T) -> Option<Node<super::{prefix}>> {{\n\
			 \tSome(value.editor().borrow().resolve(value.handle())?.green().clone())\n}}\n\n\
			 #[allow(dead_code)]\n\
			 fn role_boundary(\n\
			 \teditor: &Editor,\n\
			 \towner: Handle,\n\
			 \trole: ::pulsars_syntax::SyntaxRoleId,\n\
			 ) -> Option<std::ops::Range<usize>> {{\n\
			 \teditor.borrow().role_boundary_at(owner, role)\n\
}}\n\n\
			 /// Green-child indices of `parent`'s syntax children of kind `kind`, in order.\n\
			 #[allow(dead_code)]\n\
			 fn matching_indices<T: AstNode<Kind = Kind, Editor = Editor>>(editor: &Editor, parent: Handle) -> Vec<usize> {{\n\
			 \tlet ed = editor.borrow();\n\
			 \tmatch ed.resolve(parent) {{\n\
			 \t\tSome(cursor) => cursor.children().iter().enumerate()\n\
			 \t\t\t.filter(|(_, c)| c.syntax_kind().is_some_and(T::matches_kind)).map(|(i, _)| i).collect(),\n\
			 \t\tNone => Vec::new(),\n\t}}\n}}\n\n\
			 /// The green-child index of the `n`-th syntax child of kind `kind`.\n\
			 #[allow(dead_code)]\n\
			 fn nth_child_index<T: AstNode<Kind = Kind, Editor = Editor>>(editor: &Editor, parent: Handle, n: usize) -> Option<usize> {{\n\
			 \tmatching_indices::<T>(editor, parent).into_iter().nth(n)\n}}\n\n\
			 /// The `n`-th child castable to `T` (by `T::KIND`), as a typed node.\n\
			 #[allow(dead_code)]\n\
			 fn nth_child<T: AstNode<Kind = Kind, Editor = Editor>>(editor: &Editor, parent: Handle, n: usize) -> Option<T> {{\n\
			 \tlet index = matching_indices::<T>(editor, parent).into_iter().nth(n)?;\n\
			 \tlet handle = editor.borrow_mut().child(parent, index)?;\n\
			 \tT::cast(editor, handle)\n}}\n\n\
			 /// All children castable to `T`, lazily minting handles from a cloned editor.\n\
			 #[allow(dead_code)]\n\
			 fn children<T: AstNode<Kind = Kind, Editor = Editor>>(editor: &Editor, parent: Handle, offset: usize) -> AstChildren<T> {{\n\
			 \tAstChildren {{\n\
			 \t\teditor: editor.clone(),\n\
			 \t\tparent,\n\
			 \t\tindices: matching_indices::<T>(editor, parent).into_iter().skip(offset),\n\
			 \t\tmarker: PhantomData,\n\
			 \t}}\n}}\n\n\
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
			 /// The current range of the `n`-th token child of kind `kind`.\n\
			 #[allow(dead_code)]\n\
			 fn nth_token_span(editor: &Editor, parent: Handle, kind: &str, n: usize) -> Option<std::ops::Range<usize>> {{\n\
			 \tlet ed = editor.borrow();\n\
			 \tlet cursor = ed.resolve(parent)?;\n\
			 \tlet child = cursor.children().into_iter().filter(|c| c.is_token() && c.kind() == kind).nth(n)?;\n\
			 \tlet (start, end) = child.span();\n\
			 \tSome(start..end)\n}}\n\n\
			 /// Current ranges of every token child of kind `kind`.\n\
			 #[allow(dead_code)]\n\
			 fn token_spans(editor: &Editor, parent: Handle, kind: &str) -> Vec<std::ops::Range<usize>> {{\n\
			 \tlet ed = editor.borrow();\n\
			 \tmatch ed.resolve(parent) {{\n\
			 \t\tSome(cursor) => cursor.children().into_iter().filter(|c| c.is_token() && c.kind() == kind).map(|child| {{ let (start, end) = child.span(); start..end }}).collect(),\n\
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
				 fn is_trivia_kind({trivia_parameter}: &str) -> bool {{ {trivia_match} }}\n\n\
				 /// Whether `node` contains exactly one significant token with `spelling`.\n\
				 ///\n\
				 /// Parser error-recovery subtrees (`Error` nodes) and recovered stray tokens are not\n\
				 /// significant: a keyword followed by a recovered token (`match @ …`) still matches by its\n\
				 /// sole real token, so the reserved form is recognized rather than lost to the fallback.\n\
				 #[doc(hidden)]\n\
				 pub fn __pulsars_matches_exact<T: AstNode<Kind = Kind, Editor = Editor>>(node: &T, spelling: &str) -> bool {{\n\
				 \tfn walk(cursor: &::pulsars_syntax::Cursor<super::{prefix}>, spelling: &str, seen: &mut bool) -> bool {{\n\
				 \t\tif cursor.is_token() {{\n\
				 \t\t\tif is_trivia_kind(cursor.kind()) || cursor.kind() == \"Error\" {{ return true; }}\n\
				 \t\t\tif *seen || cursor.text() != spelling {{ return false; }}\n\
				 \t\t\t*seen = true;\n\
				 \t\t\treturn true;\n\
				 \t\t}}\n\
				 \t\tif cursor.kind() == \"Error\" {{ return true; }}\n\
				 \t\tcursor.children().iter().all(|child| walk(child, spelling, seen))\n\
				 \t}}\n\
				 \tlet editor = node.editor().borrow();\n\
				 \tlet Some(cursor) = editor.resolve(node.handle()) else {{ return false; }};\n\
				 \tlet mut seen = false;\n\
				 \twalk(&cursor, spelling, &mut seen) && seen\n\
				 }}\n\n\
				 /// The text of the `n`-th token child of *any* kind (the operator token of a\n\
			 /// Pratt node — what fixes `binary` to `+` vs `*`).\n\
			 #[allow(dead_code)]\n\
			 fn nth_any_token(editor: &Editor, parent: Handle, n: usize) -> Option<String> {{\n\
			 \tlet ed = editor.borrow();\n\
			 \tlet cursor = ed.resolve(parent)?;\n\
			 \tcursor.children().iter().filter(|c| c.is_token() && !is_trivia_kind(c.kind())).nth(n).map(|c| c.text())\n}}\n\n\
			 /// Current range of the `n`-th significant token child of any kind.\n\
			 #[allow(dead_code)]\n\
			 fn nth_any_token_span(editor: &Editor, parent: Handle, n: usize) -> Option<std::ops::Range<usize>> {{\n\
			 \tlet ed = editor.borrow();\n\
			 \tlet cursor = ed.resolve(parent)?;\n\
			 \tlet child = cursor.children().into_iter().filter(|c| c.is_token() && !is_trivia_kind(c.kind())).nth(n)?;\n\
			 \tlet (start, end) = child.span();\n\
			 \tSome(start..end)\n}}\n\n\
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
			 fn clear_optional<T: AstNode<Kind = Kind, Editor = Editor>>(editor: &Editor, parent: Handle, n: usize) -> bool {{\n\
			 \tlet Some(index) = nth_child_index::<T>(editor, parent, n) else {{ return false; }};\n\
			 \tif !editor.borrow_mut().remove_child(parent, index) {{ return false; }}\n\
			 \tif index > 0 {{\n\
			 \t\tlet prev = editor.borrow_mut().child(parent, index - 1);\n\
			 \t\tlet prev_is_token = prev.and_then(|h| editor.borrow().is_token(h)) == Some(true);\n\
			 \t\tif prev_is_token {{ editor.borrow_mut().remove_child(parent, index - 1); }}\n\t}}\n\
			 \ttrue\n}}\n",
			name = self.name()
		);

		format!("{header}{body}{location_collectors}")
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

fn category_cast_relations(categories: &[(String, Vec<String>)]) -> Vec<(String, String)> {
	fn collect(
		source: &str,
		current: &str,
		categories: &HashMap<&str, &[String]>,
		visited: &mut std::collections::HashSet<String>,
		relations: &mut std::collections::HashSet<(String, String)>,
	) {
		let Some(members) = categories.get(current) else {
			return;
		};
		for member in *members {
			if member != source {
				relations.insert((source.to_owned(), member.clone()));
			}
			if visited.insert(member.clone()) {
				collect(source, member, categories, visited, relations);
			}
		}
	}

	let categories = categories
		.iter()
		.map(|(name, members)| (name.as_str(), members.as_slice()))
		.collect::<HashMap<_, _>>();
	let mut relations = std::collections::HashSet::new();
	for source in categories.keys() {
		collect(
			source,
			source,
			&categories,
			&mut std::collections::HashSet::new(),
			&mut relations,
		);
	}
	let mut relations = relations.into_iter().collect::<Vec<_>>();
	relations.sort();
	relations
}

fn location_collector(name: &str) -> String {
	format!("collect_{}_locations", pascal_case(name))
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
/// `child`. Irregular cases (cf. `matches` → `match`) remain a known limitation of
/// suffix-stripping rules.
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
pub(crate) fn pascal_case(name: &str) -> String {
	name
		.split(['_', '-', ' '])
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
