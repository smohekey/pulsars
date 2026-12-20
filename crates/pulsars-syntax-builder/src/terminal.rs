use std::rc::Rc;

use crate::Expression;

/// The implicit lexer mode every terminal belongs to unless [`Terminal::in_modes`]
/// says otherwise. It is mode 0 in the compiled table.
pub const DEFAULT_MODE: &str = "default";

#[derive(Clone, Debug)]
pub struct Terminal(Rc<Inner>);

impl Terminal {
	/// The regex pattern this terminal matches.  Also used to deduplicate
	/// terminals while compiling: two terminals with the same `value` collapse
	/// to a single column in the parse table.
	pub fn value(&self) -> &str {
		&self.0.value
	}

	/// Display name for diagnostics.  Falls back to [`Terminal::value`] when no
	/// explicit name was given.
	pub fn name(&self) -> &str {
		self.0.name.as_deref().unwrap_or(&self.0.value)
	}

	/// Whether this is trivia (whitespace / comments): lexed and kept in the
	/// tree, but filtered out of the token stream the parser sees.
	pub fn is_trivia(&self) -> bool {
		self.0.trivia
	}

	/// The lexer modes this terminal can be matched in (default: `["default"]`).
	pub fn modes(&self) -> &[String] {
		&self.0.modes
	}

	/// Whether this terminal matches an exact literal (`token`/`named_token`) rather
	/// than a regex (`regex`/`named_regex`/`trivia_regex`). Exact terminals are
	/// ordered before regex terminals so that on an equal-length lexer match a
	/// keyword (exact) wins over an identifier (regex), while longest-match still
	/// lets a longer identifier (e.g. `functions` vs the keyword `function`) win.
	pub fn is_exact(&self) -> bool {
		self.0.exact
	}

	/// Return a copy of this terminal that lives in `modes` (replacing the
	/// default). A terminal can be in several modes (e.g. a backtick that both
	/// opens and closes a template lives in `default` and `template`).
	pub fn in_modes<'a>(&self, modes: impl IntoIterator<Item = &'a str>) -> Terminal {
		Terminal(Rc::new(Inner {
			value: self.0.value.clone(),
			name: self.0.name.clone(),
			trivia: self.0.trivia,
			exact: self.0.exact,
			modes: modes.into_iter().map(str::to_owned).collect(),
			contextual_fallback: self.0.contextual_fallback.clone(),
			member_fallback: self.0.member_fallback.clone(),
			guard: self.0.guard.clone(),
			not_followed_by: self.0.not_followed_by.clone(),
			start_anchored: self.0.start_anchored,
			breaking: self.0.breaking,
		}))
	}

	/// Mark this terminal as a **contextual keyword**: it lexes as itself (the keyword
	/// wins the equal-length tie), but the parser also accepts it wherever `fallback`
	/// (the identifier terminal) is expected. So `from`/`type`/`of`/… work both as
	/// keywords and as ordinary identifiers (`const from = 1`).
	pub fn contextual(&self, fallback: &Terminal) -> Terminal {
		Terminal(Rc::new(Inner {
			value: self.0.value.clone(),
			name: self.0.name.clone(),
			trivia: self.0.trivia,
			exact: self.0.exact,
			modes: self.0.modes.clone(),
			contextual_fallback: Some(fallback.value().to_owned()),
			member_fallback: self.0.member_fallback.clone(),
			guard: self.0.guard.clone(),
			not_followed_by: self.0.not_followed_by.clone(),
			start_anchored: self.0.start_anchored,
			breaking: self.0.breaking,
		}))
	}

	/// The identifier terminal's value this contextual keyword falls back to, if any.
	pub fn contextual_fallback(&self) -> Option<&str> {
		self.0.contextual_fallback.as_deref()
	}

	/// Mark this terminal as a **name-fallback keyword**: a reserved word that the parser
	/// additionally accepts — re-kinded to `fallback` (the identifier terminal) — at a
	/// [`name_slot`](crate::name_slot) declared for `fallback` (the Pratt member led is one such
	/// position). Unlike [`contextual`](Self::contextual) the acceptance is *scoped to those
	/// positions*, so it does not make the keyword an identifier everywhere an identifier is
	/// expected.
	pub fn name_fallback(&self, fallback: &Terminal) -> Terminal {
		Terminal(Rc::new(Inner {
			value: self.0.value.clone(),
			name: self.0.name.clone(),
			trivia: self.0.trivia,
			exact: self.0.exact,
			modes: self.0.modes.clone(),
			contextual_fallback: self.0.contextual_fallback.clone(),
			member_fallback: Some(fallback.value().to_owned()),
			guard: self.0.guard.clone(),
			not_followed_by: self.0.not_followed_by.clone(),
			start_anchored: self.0.start_anchored,
			breaking: self.0.breaking,
		}))
	}

	/// The identifier terminal's value this member-name keyword re-kinds to, if any.
	pub fn member_fallback(&self) -> Option<&str> {
		self.0.member_fallback.as_deref()
	}

	/// A copy of this terminal that is **not matched when immediately followed** by a byte
	/// in any of `ranges` (inclusive, ASCII) — a bounded negative lookahead. For example,
	/// an optional-chaining operator `?.` with `[('0', '9')]` makes `a?.5` lex `?` then
	/// `.5` instead of `?.` then `5`. The lexer vetoes the longer match and falls back to
	/// a shorter token.
	pub fn not_followed_by(&self, ranges: &[(char, char)]) -> Terminal {
		Terminal(Rc::new(Inner {
			value: self.0.value.clone(),
			name: self.0.name.clone(),
			trivia: self.0.trivia,
			exact: self.0.exact,
			modes: self.0.modes.clone(),
			contextual_fallback: self.0.contextual_fallback.clone(),
			member_fallback: self.0.member_fallback.clone(),
			guard: self.0.guard.clone(),
			not_followed_by: ranges
				.iter()
				.map(|&(lo, hi)| (lo as u8, hi as u8))
				.collect(),
			start_anchored: self.0.start_anchored,
			breaking: self.0.breaking,
		}))
	}

	/// The inclusive ASCII byte ranges this terminal must not be followed by (see
	/// [`Terminal::not_followed_by`]); empty for the common case.
	pub fn forbidden_following(&self) -> &[(u8, u8)] {
		&self.0.not_followed_by
	}

	/// A copy of this terminal that matches **only at byte offset 0** of the source — for a
	/// token a grammar defines only at the very start of input. Any preceding trivia (a space or
	/// comment) advances the lexer offset and prevents the match.
	pub fn anchored_start(&self) -> Terminal {
		Terminal(Rc::new(Inner {
			value: self.0.value.clone(),
			name: self.0.name.clone(),
			trivia: self.0.trivia,
			exact: self.0.exact,
			modes: self.0.modes.clone(),
			contextual_fallback: self.0.contextual_fallback.clone(),
			member_fallback: self.0.member_fallback.clone(),
			guard: self.0.guard.clone(),
			not_followed_by: self.0.not_followed_by.clone(),
			start_anchored: true,
			breaking: self.0.breaking,
		}))
	}

	/// Whether this terminal is start-anchored (matches only at byte offset 0); see
	/// [`Terminal::anchored_start`].
	pub fn is_start_anchored(&self) -> bool {
		self.0.start_anchored
	}

	/// A copy of this trivia terminal marked as **breaking**: trivia of this kind carries a
	/// boundary. A node close places trailing trivia up to and including a breaking token
	/// (whichever direction the [`TriviaPolicy`](crate::TriviaPolicy) sets for a breakless
	/// run), and a zero-width break guard treats it as a break. Only meaningful on trivia
	/// terminals — the compiler rejects it on a significant one.
	pub fn breaking(&self) -> Terminal {
		Terminal(Rc::new(Inner {
			value: self.0.value.clone(),
			name: self.0.name.clone(),
			trivia: self.0.trivia,
			exact: self.0.exact,
			modes: self.0.modes.clone(),
			contextual_fallback: self.0.contextual_fallback.clone(),
			member_fallback: self.0.member_fallback.clone(),
			guard: self.0.guard.clone(),
			not_followed_by: self.0.not_followed_by.clone(),
			start_anchored: self.0.start_anchored,
			breaking: true,
		}))
	}

	/// Whether this is a **breaking** trivia terminal; see [`Terminal::breaking`].
	pub fn is_breaking(&self) -> bool {
		self.0.breaking
	}

	/// Whether this is a **zero-width assertion** (see [`assert()`]): it matches no bytes — the
	/// parser checks its [`Guard`] against the lookahead and consumes nothing. Excluded from
	/// the lexer DFA and treated as nullable with an empty FIRST set, so a production
	/// `[assertion, X]` is selected on FIRST(X) and the guard is then verified at parse time.
	pub fn is_assertion(&self) -> bool {
		self.0.guard.is_some()
	}

	/// The [`Guard`] a zero-width assertion terminal checks against the lookahead; `None` for a
	/// lexed terminal. The compiler lowers it to the runtime predicate.
	pub fn guard(&self) -> Option<&Guard> {
		self.0.guard.as_ref()
	}
}

/// A composable predicate over the lookahead, checked by a zero-width assertion built with
/// [`assert()`]. It is the general shape behind every guard — break, negative lookahead,
/// adjacency, multi-token — built from three primitives ([`break_before`], [`adjacent_gap`],
/// [`token_in`]) and the combinators [`not`], [`all`], [`any`].
#[derive(Clone, Debug)]
pub enum Guard {
	/// A breaking trivia token precedes the lookahead — the grammar's notion of a break.
	Break,
	/// The gap before the lookahead is empty: the previous token and the lookahead touch.
	Adjacent,
	/// The significant token `offset` positions ahead (0 is the current lookahead) is one of
	/// these terminals.
	TokenIn { offset: usize, set: Vec<Terminal> },
	/// Negation.
	Not(Box<Guard>),
	/// Holds when *every* member holds.
	All(Vec<Guard>),
	/// Holds when *any* member holds.
	Any(Vec<Guard>),
}

impl Guard {
	/// A canonical string encoding, so two structurally-equal guards produce the same assertion
	/// terminal (and share a parse-table column) while distinct guards do not.
	fn canonical(&self) -> String {
		match self {
			Guard::Break => "B".to_owned(),
			Guard::Adjacent => "A".to_owned(),
			Guard::TokenIn { offset, set } => {
				let mut values: Vec<&str> = set.iter().map(Terminal::value).collect();
				values.sort_unstable();
				values.dedup();
				format!("T{offset}({})", values.join(","))
			}
			Guard::Not(inner) => format!("!{}", inner.canonical()),
			Guard::All(members) => format!("&({})", encode_members(members)),
			Guard::Any(members) => format!("|({})", encode_members(members)),
		}
	}
}

fn encode_members(members: &[Guard]) -> String {
	members
		.iter()
		.map(Guard::canonical)
		.collect::<Vec<_>>()
		.join(";")
}

/// A break-before primitive: holds when a breaking trivia token precedes the lookahead.
pub fn break_before() -> Guard {
	Guard::Break
}

/// An adjacency primitive: holds when the gap before the lookahead is empty (the previous
/// token and the lookahead touch), letting a token-adjacency rule (`name:` vs `name :`) be
/// expressed in an otherwise whitespace-insensitive grammar.
pub fn adjacent_gap() -> Guard {
	Guard::Adjacent
}

/// A lookahead primitive: holds when the significant token `offset` positions ahead (0 is the
/// current lookahead) is one of `set`.
pub fn token_in(offset: usize, set: &[&Terminal]) -> Guard {
	Guard::TokenIn {
		offset,
		set: set.iter().map(|t| (*t).clone()).collect(),
	}
}

/// Negate a guard.
pub fn not(guard: Guard) -> Guard {
	Guard::Not(Box::new(guard))
}

/// Conjunction: holds when every member holds.
pub fn all(members: Vec<Guard>) -> Guard {
	Guard::All(members)
}

/// Disjunction: holds when any member holds.
pub fn any(members: Vec<Guard>) -> Guard {
	Guard::Any(members)
}

/// A zero-width assertion terminal that checks `guard` against the lookahead, consuming
/// nothing. Placed in a production before the symbol it guards (`seq((assert(g), &x))`), its
/// reading survives only when the guard holds. Structurally-equal guards share one column.
pub fn assert(guard: Guard) -> Terminal {
	let value = format!("\u{0}guard\u{1}{}", guard.canonical());
	Terminal(Rc::new(Inner {
		value,
		name: Some("guard".to_owned()),
		trivia: false,
		exact: false,
		modes: vec![DEFAULT_MODE.to_owned()],
		contextual_fallback: None,
		member_fallback: None,
		guard: Some(guard),
		not_followed_by: Vec::new(),
		start_anchored: false,
		breaking: false,
	}))
}

/// A zero-width **negative lookahead**: it consumes nothing and its reading survives only when
/// the next significant token is **not** one of `forbidden`. The pure form — for the same
/// guard with a line-break escape, compose `any(vec![not(token_in(0, ...)), break_before()])`.
pub fn not_followed_by_one_of(forbidden: &[&Terminal]) -> Terminal {
	assert(not(token_in(0, forbidden)))
}

/// A zero-width **two-token lookahead**: it consumes nothing and its reading dies *only* when
/// the current lookahead is `trigger` **and** the token immediately after it is one of
/// `forbidden`. Placed at the front of a production, `not_when_followed_by(kw, [ident, open])`
/// makes that reading die on `kw ident` / `kw open` while leaving other continuations alone.
pub fn not_when_followed_by(trigger: &Terminal, forbidden: &[&Terminal]) -> Terminal {
	assert(not(all(vec![
		token_in(0, &[trigger]),
		token_in(1, forbidden),
	])))
}

impl From<&Terminal> for Expression {
	fn from(value: &Terminal) -> Self {
		Expression::Terminal(value.clone())
	}
}

#[derive(Debug)]
struct Inner {
	value: String,
	name: Option<String>,
	trivia: bool,
	/// True for exact-literal terminals (`token`/`named_token`), false for regex
	/// terminals. Drives the exact-before-regex lexer ordering (see [`Terminal::is_exact`]).
	exact: bool,
	modes: Vec<String>,
	/// `Some(identifier_value)` for a contextual keyword (see [`Terminal::contextual`]).
	contextual_fallback: Option<String>,
	/// `Some(identifier_value)` for a **member-name keyword** (see
	/// [`Terminal::member_name`]): accepted as an identifier only in member-access
	/// position (`obj.class`), without the global acceptance of `contextual`.
	member_fallback: Option<String>,
	/// `Some(guard)` for a zero-width assertion (see [`assert`]): a composable predicate over
	/// the lookahead the parser checks, consuming nothing. `None` for a lexed terminal.
	guard: Option<Guard>,
	/// Inclusive ASCII byte ranges this terminal must not be followed by (see
	/// [`Terminal::not_followed_by`]).
	not_followed_by: Vec<(u8, u8)>,
	/// True for a **start-anchored** terminal (see [`Terminal::anchored_start`]): it matches
	/// only at byte offset 0 of the source — a token a grammar defines only at the very start.
	/// Leading trivia advances the offset, so a preceding space/comment prevents the match.
	start_anchored: bool,
	/// True for a **breaking** trivia terminal (see [`Terminal::breaking`]): trivia of this
	/// kind carries a boundary — a node close places trailing trivia up to and including it,
	/// and a zero-width break guard treats it as a break. Only meaningful on trivia terminals.
	breaking: bool,
}

impl Inner {
	/// Build the public [`Terminal`] handle around a fresh `Inner`. Deliberately not
	/// called `new`: it does not return `Self`.
	fn terminal(value: String, name: Option<String>, trivia: bool, exact: bool) -> Terminal {
		Terminal(Rc::new(Inner {
			value,
			name,
			trivia,
			exact,
			modes: vec![DEFAULT_MODE.to_owned()],
			contextual_fallback: None,
			member_fallback: None,
			guard: None,
			not_followed_by: Vec::new(),
			start_anchored: false,
			breaking: false,
		}))
	}
}

/// A terminal matching a **literal string** — the value is regex-escaped, so punctuation
/// is matched verbatim. The common case for keywords and operators. Use [`named_token`]
/// to attach a display name for diagnostics.
pub fn token(value: impl AsRef<str>) -> Terminal {
	Inner::terminal(regex::escape(value.as_ref()), None, false, true)
}

/// A terminal matching a **regular-expression pattern** (taken as-is, not escaped) — for
/// token classes like identifiers or numbers. Use [`named_regex`] to attach a display
/// name, or [`trivia_regex`] for whitespace and comments (which the tree keeps but the
/// grammar skips).
pub fn regex(value: impl AsRef<str>) -> Terminal {
	Inner::terminal(value.as_ref().to_owned(), None, false, false)
}

/// Like [`token`], but with an explicit display name for diagnostics.
pub fn named_token(name: impl AsRef<str>, value: impl AsRef<str>) -> Terminal {
	Inner::terminal(
		regex::escape(value.as_ref()),
		Some(name.as_ref().to_owned()),
		false,
		true,
	)
}

/// Like [`regex()`], but with an explicit display name for diagnostics.
pub fn named_regex(name: impl AsRef<str>, value: impl AsRef<str>) -> Terminal {
	Inner::terminal(
		value.as_ref().to_owned(),
		Some(name.as_ref().to_owned()),
		false,
		false,
	)
}

/// A trivia terminal matched by a raw regex (e.g. whitespace, comments). Lexed
/// and kept in the tree, but never fed to the parser.
pub fn trivia_regex(name: impl AsRef<str>, value: impl AsRef<str>) -> Terminal {
	Inner::terminal(
		value.as_ref().to_owned(),
		Some(name.as_ref().to_owned()),
		true,
		false,
	)
}

/// A zero-width **adjacency** assertion: it consumes nothing and succeeds only when the
/// trivia gap before the next token is empty — i.e. the previous token and the next one
/// touch (their spans are contiguous). Placed in a production *between* the two symbols
/// whose adjacency it requires (`seq((&word(), adjacent(), &colon(), …))`), it makes the
/// spaced reading (`name : v`) die while the touching reading (`name: v`) survives. This is
/// how a token-adjacency rule (`a.b` vs `a . b`, postfix `a!` vs `a !`) is expressed in an
/// otherwise whitespace-insensitive grammar. A convenience for [`assert()`](assert()) on
/// `adjacent_gap()`: `assert(adjacent_gap())`.
pub fn adjacent() -> Terminal {
	assert(adjacent_gap())
}

/// A zero-width **break guard**: it consumes nothing and succeeds only when *no* breaking
/// trivia token precedes the next token. Placed in a production before the symbol it guards
/// (`seq((no_break_before(), &expression))`), a break makes the guarded reading die. A
/// convenience for [`assert()`](assert()) on `not(break_before())`: `assert(not(break_before()))`.
pub fn no_break_before() -> Terminal {
	assert(not(break_before()))
}
