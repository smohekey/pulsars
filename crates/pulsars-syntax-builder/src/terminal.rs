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
			assertion: self.0.assertion,
			assertion_adjacent: self.0.assertion_adjacent,
			assertion_forbidden: self.0.assertion_forbidden.clone(),
			assertion_trigger: self.0.assertion_trigger.clone(),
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
			assertion: self.0.assertion,
			assertion_adjacent: self.0.assertion_adjacent,
			assertion_forbidden: self.0.assertion_forbidden.clone(),
			assertion_trigger: self.0.assertion_trigger.clone(),
			not_followed_by: self.0.not_followed_by.clone(),
			start_anchored: self.0.start_anchored,
			breaking: self.0.breaking,
		}))
	}

	/// The identifier terminal's value this contextual keyword falls back to, if any.
	pub fn contextual_fallback(&self) -> Option<&str> {
		self.0.contextual_fallback.as_deref()
	}

	/// Mark this terminal as a **member-name keyword**: a reserved word (`class`,
	/// `catch`, `default`, …) that the parser additionally accepts — re-kinded to
	/// `fallback` (the identifier terminal) — in member-access position (`obj.class`,
	/// `promise.catch`). Unlike [`contextual`](Self::contextual) this acceptance is
	/// *scoped to the Pratt member led*, so it does not make the keyword an identifier
	/// at statement/atom position (which would make `class`/`function`/… ambiguous).
	pub fn member_name(&self, fallback: &Terminal) -> Terminal {
		Terminal(Rc::new(Inner {
			value: self.0.value.clone(),
			name: self.0.name.clone(),
			trivia: self.0.trivia,
			exact: self.0.exact,
			modes: self.0.modes.clone(),
			contextual_fallback: self.0.contextual_fallback.clone(),
			member_fallback: Some(fallback.value().to_owned()),
			assertion: self.0.assertion,
			assertion_adjacent: self.0.assertion_adjacent,
			assertion_forbidden: self.0.assertion_forbidden.clone(),
			assertion_trigger: self.0.assertion_trigger.clone(),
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
	/// in any of `ranges` (inclusive, ASCII) — a bounded negative lookahead. JS `?.` uses
	/// `[('0', '9')]` so `a?.5` lexes `?` then `.5` (a conditional) instead of `?.` then
	/// `5`. The lexer vetoes the longer match and falls back to a shorter token.
	pub fn not_followed_by(&self, ranges: &[(char, char)]) -> Terminal {
		Terminal(Rc::new(Inner {
			value: self.0.value.clone(),
			name: self.0.name.clone(),
			trivia: self.0.trivia,
			exact: self.0.exact,
			modes: self.0.modes.clone(),
			contextual_fallback: self.0.contextual_fallback.clone(),
			member_fallback: self.0.member_fallback.clone(),
			assertion: self.0.assertion,
			assertion_adjacent: self.0.assertion_adjacent,
			assertion_forbidden: self.0.assertion_forbidden.clone(),
			assertion_trigger: self.0.assertion_trigger.clone(),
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

	/// A copy of this terminal that matches **only at byte offset 0** of the source. For the
	/// `#!` hashbang comment (§12.5): it is only a hashbang at the very start of input, so a
	/// preceding space or comment (which advances the lexer offset) prevents the match.
	pub fn anchored_start(&self) -> Terminal {
		Terminal(Rc::new(Inner {
			value: self.0.value.clone(),
			name: self.0.name.clone(),
			trivia: self.0.trivia,
			exact: self.0.exact,
			modes: self.0.modes.clone(),
			contextual_fallback: self.0.contextual_fallback.clone(),
			member_fallback: self.0.member_fallback.clone(),
			assertion: self.0.assertion,
			assertion_adjacent: self.0.assertion_adjacent,
			assertion_forbidden: self.0.assertion_forbidden.clone(),
			assertion_trigger: self.0.assertion_trigger.clone(),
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
			assertion: self.0.assertion,
			assertion_adjacent: self.0.assertion_adjacent,
			assertion_forbidden: self.0.assertion_forbidden.clone(),
			assertion_trigger: self.0.assertion_trigger.clone(),
			not_followed_by: self.0.not_followed_by.clone(),
			start_anchored: self.0.start_anchored,
			breaking: true,
		}))
	}

	/// Whether this is a **breaking** trivia terminal; see [`Terminal::breaking`].
	pub fn is_breaking(&self) -> bool {
		self.0.breaking
	}

	/// Whether this is a **zero-width assertion** (a [`no_line_terminator`] guard): it
	/// matches no bytes — the parser checks a predicate (no line terminator precedes the
	/// lookahead) and consumes nothing. Excluded from the lexer DFA and treated as
	/// nullable with an empty FIRST set, so a production `[assertion, X]` is selected on
	/// FIRST(X) and the assertion is then verified at parse time.
	pub fn is_assertion(&self) -> bool {
		self.0.assertion
	}

	/// Whether this is an **adjacency** assertion (an [`adjacent`] guard): it matches no
	/// bytes and succeeds only when the trivia gap before the lookahead is empty (the
	/// previous token and the lookahead touch). Implies [`is_assertion`](Self::is_assertion).
	pub fn is_assertion_adjacent(&self) -> bool {
		self.0.assertion_adjacent
	}

	/// The terminal values a follow-gated assertion forbids the lookahead to be (unless a
	/// line terminator precedes it). `None` for a plain `no_line_terminator` assertion.
	pub fn assertion_forbidden(&self) -> Option<&[String]> {
		self.0.assertion_forbidden.as_deref()
	}

	/// For a **two-token** assertion (see [`Terminal::not_followed_after`]): the trigger
	/// terminal's value; `None` otherwise.
	pub fn assertion_trigger(&self) -> Option<&str> {
		self.0.assertion_trigger.as_deref()
	}
}

/// A zero-width **follow-gated assertion**: it consumes nothing and succeeds only when the
/// next significant token is **not** one of `forbidden` — *or* a line terminator precedes
/// it (the ASI escape hatch). Used for TS instantiation expressions (`f<T>`): the type
/// arguments are accepted as an expression unless an operand-starting token follows on the
/// same line (which would be an `a < b > c` comparison). One sentinel terminal — never
/// lexed — so all uses share a single column.
pub fn not_followed_by_one_of(forbidden: &[&Terminal]) -> Terminal {
	Terminal(Rc::new(Inner {
		value: "\u{0}not-followed-by-one-of".to_owned(),
		name: Some("not-followed-by".to_owned()),
		trivia: false,
		exact: false,
		modes: vec![DEFAULT_MODE.to_owned()],
		contextual_fallback: None,
		member_fallback: None,
		assertion: true,
		assertion_adjacent: false,
		assertion_forbidden: Some(forbidden.iter().map(|t| t.value().to_owned()).collect()),
		assertion_trigger: None,
		not_followed_by: Vec::new(),
		start_anchored: false,
		breaking: false,
	}))
}

/// A zero-width **two-token assertion**: it consumes nothing and succeeds *unless* the current
/// lookahead token is `trigger` **and** the token immediately after it is one of `forbidden`.
/// When the current token is not `trigger`, it always succeeds. Realizes ECMAScript's
/// `ExpressionStatement` lookahead restriction for `let`: placed at the front of the
/// expression-statement, `not_followed_after(let, [ident, [, {])` makes the expression reading
/// die on `let x` / `let [a]` (so a `let` *declaration* is taken) while leaving `let + 1`,
/// `let.foo`, `let = 5` (sloppy-mode `let`-as-identifier) as expressions. The trigger scopes the
/// restriction to `let` so it doesn't disturb any other statement. One sentinel per trigger.
pub fn not_followed_after(trigger: &Terminal, forbidden: &[&Terminal]) -> Terminal {
	Terminal(Rc::new(Inner {
		value: format!("\u{0}not-followed-after\u{1}{}", trigger.value()),
		name: Some("not-followed-after".to_owned()),
		trivia: false,
		exact: false,
		modes: vec![DEFAULT_MODE.to_owned()],
		contextual_fallback: None,
		member_fallback: None,
		assertion: true,
		assertion_adjacent: false,
		assertion_forbidden: Some(forbidden.iter().map(|t| t.value().to_owned()).collect()),
		assertion_trigger: Some(trigger.value().to_owned()),
		not_followed_by: Vec::new(),
		start_anchored: false,
		breaking: false,
	}))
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
	/// True for a zero-width assertion (see [`Terminal::is_assertion`]).
	assertion: bool,
	/// True for an **adjacency** assertion (see [`adjacent`]): a zero-width guard that
	/// succeeds only when the trivia gap before the lookahead is empty — i.e. the
	/// previous token and the lookahead touch. Always implies `assertion`.
	assertion_adjacent: bool,
	/// For a **follow-gated** assertion (see [`Terminal::not_followed_by_one_of`]): the
	/// terminal *values* the lookahead must not be, unless a line terminator precedes it.
	/// `None` for a plain `[no LineTerminator here]` assertion.
	assertion_forbidden: Option<Vec<String>>,
	/// For a **two-token** assertion (see [`Terminal::not_followed_after`]): the terminal
	/// *value* of the trigger. The `assertion_forbidden` set is then checked against the token
	/// *after* the current one, and only when the current token equals this trigger. `None`
	/// for a one-token (`not_followed_by_one_of`) or plain assertion.
	assertion_trigger: Option<String>,
	/// Inclusive ASCII byte ranges this terminal must not be followed by (see
	/// [`Terminal::not_followed_by`]).
	not_followed_by: Vec<(u8, u8)>,
	/// True for a **start-anchored** terminal (see [`Terminal::anchored_start`]): it matches
	/// only at byte offset 0 of the source. Used for the `#!` hashbang comment (§12.5), which
	/// is only a hashbang at the very start — leading trivia advances the offset, so a
	/// preceding space/comment naturally prevents the match.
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
			assertion: false,
			assertion_adjacent: false,
			assertion_forbidden: None,
			assertion_trigger: None,
			not_followed_by: Vec::new(),
			start_anchored: false,
			breaking: false,
		}))
	}
}

pub fn token(value: impl AsRef<str>) -> Terminal {
	Inner::terminal(regex::escape(value.as_ref()), None, false, true)
}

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

/// Like [`regex`], but with an explicit display name for diagnostics.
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
/// spaced reading (`name : v`) die while the touching reading (`name: v`) survives. This
/// is how a token-adjacency language rule (`$word` vs `$ word`, `a.b` vs `a . b`, postfix
/// `a!` vs `a !`) is expressed in an otherwise whitespace-insensitive grammar. Like the
/// other assertions it is excluded from the lexer DFA and treated as nullable with an
/// empty FIRST set, so a production `[…, adjacent, X]` is selected on FIRST(X) and the
/// gap is then checked at parse time. One sentinel terminal — never lexed — so all uses
/// share a single parse-table column.
pub fn adjacent() -> Terminal {
	Terminal(Rc::new(Inner {
		value: "\u{0}adjacent".to_owned(),
		name: Some("adjacent".to_owned()),
		trivia: false,
		exact: false,
		modes: vec![DEFAULT_MODE.to_owned()],
		contextual_fallback: None,
		member_fallback: None,
		assertion: true,
		assertion_adjacent: true,
		assertion_forbidden: None,
		assertion_trigger: None,
		not_followed_by: Vec::new(),
		start_anchored: false,
		breaking: false,
	}))
}

/// A zero-width `[no LineTerminator here]` assertion (ECMAScript's restricted
/// productions: `return`/`throw`/`break`/`continue`/postfix `++`, etc.). Placed in a
/// production before the symbol it guards (`seq((no_line_terminator(), &expression))`),
/// it matches no bytes and succeeds only when no line terminator sits in the trivia
/// before the next token — so a newline makes the guarded reading die, and ASI inserts
/// a semicolon. See [`Terminal::is_assertion`].
pub fn no_line_terminator() -> Terminal {
	// A sentinel `value` (never compiled to a regex — assertions are excluded from the
	// lexer DFA) that is unique for the compiler's terminal de-duplication.
	Terminal(Rc::new(Inner {
		value: "\u{0}no-line-terminator".to_owned(),
		name: Some("no-line-terminator".to_owned()),
		trivia: false,
		exact: false,
		modes: vec![DEFAULT_MODE.to_owned()],
		contextual_fallback: None,
		member_fallback: None,
		assertion: true,
		assertion_adjacent: false,
		assertion_forbidden: None,
		assertion_trigger: None,
		not_followed_by: Vec::new(),
		start_anchored: false,
		breaking: false,
	}))
}
