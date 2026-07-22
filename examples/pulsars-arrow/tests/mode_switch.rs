//! Trailing trivia across a lexer-mode boundary.
//!
//! `doc = pinned ";"`, where `pinned` is pinned to its own mode and `;` exists only in
//! the default one — so the rule closes immediately before a token that must be lexed in
//! a different mode.
//!
//! That ordering is awkward: `close` has to divide the trivia run before the next token's
//! mode is known, and a later `peek` in the correct mode rewinds and re-lexes. If the
//! rewind starts before trivia that was already placed, it is emitted twice. This
//! regressed exactly that way — `a ;` parsed as `a  ;` — so losslessness across a mode
//! change is asserted here directly.

use pulsars_arrow::mode_switch::{split, trailing};

#[test]
fn trailing_trivia_is_not_re_emitted_when_the_mode_changes() {
	let table = trailing::table();

	for source in ["a;", "a ;", "a  ;", "a\t;"] {
		let (tree, diagnostics) = pulsars_syntax::parse::<trailing::Modeswitch, _, _>(
			&table,
			source,
			trailing::token_id,
			trailing::rule_kind,
		);
		assert_eq!(
			tree.text(),
			source,
			"trivia placed before the close must not be re-lexed by the mode change"
		);
		assert!(diagnostics.is_empty(), "{source:?} is valid");
	}
}

#[test]
fn dividing_a_run_at_a_break_across_a_mode_change_is_also_lossless() {
	// A breaking token before the close makes part of the run trail it, so the rewind starts
	// partway through the run — the same hazard, one step further in.
	let table = split::table();

	for source in ["a\n;", "a \n\t;", "a\n\n;"] {
		let (tree, diagnostics) = pulsars_syntax::parse::<split::Modeswitch, _, _>(
			&table,
			source,
			split::token_id,
			split::rule_kind,
		);
		assert_eq!(tree.text(), source, "a divided run must survive a re-lex");
		assert!(diagnostics.is_empty(), "{source:?} is valid");
	}
}
