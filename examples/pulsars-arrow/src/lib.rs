//! A deliberately non-LL(1) language: one that needs the parser to fork.
//!
//! `(a)` and `(a) => b` are indistinguishable until the `=>`, so this grammar has no
//! LL(1) table and exists to exercise the forking driver and its code-generation path.
//! It is a fixture, not a tutorial — see `examples/pulsars-json` and
//! `examples/pulsars-arithmetic` for those.

include!(concat!(env!("OUT_DIR"), "/arrow.rs"));

/// The typed AST, generated the same way it is for an LL(1) language — the forking
/// front-end changes how the tree is *found*, not what it looks like.
pub mod ast {
	include!(concat!(env!("OUT_DIR"), "/arrow_ast.rs"));
}

/// Promoted ordinary-role regions with leading branch tokens.
pub mod role_regions {
	include!(concat!(env!("OUT_DIR"), "/role_regions.rs"));

	pub mod ast {
		include!(concat!(env!("OUT_DIR"), "/role_regions_ast.rs"));
	}
}

/// One tiny `item*` language per [`TriviaPolicy`](pulsars_syntax::TriviaPolicy), so a test
/// can compare where a line break lands under each. Only the policy differs.
pub mod trivia {
	pub mod leading {
		include!(concat!(env!("OUT_DIR"), "/items_leading.rs"));
	}
	pub mod trailing {
		include!(concat!(env!("OUT_DIR"), "/items_trailing.rs"));
	}
	pub mod leading_split {
		include!(concat!(env!("OUT_DIR"), "/items_leading_split.rs"));
	}
	pub mod trailing_split {
		include!(concat!(env!("OUT_DIR"), "/items_trailing_split.rs"));
	}
}

/// The zero-width adjacency guard: the same grammar with and without it, so a test can
/// attribute a rejected gap to the guard rather than to the token stream.
pub mod adjacency {
	pub mod guarded {
		include!(concat!(env!("OUT_DIR"), "/adjacency_guarded.rs"));
	}
	pub mod plain {
		include!(concat!(env!("OUT_DIR"), "/adjacency_plain.rs"));
	}
}

/// A contextual keyword — lexes as itself, accepted where an identifier is expected.
pub mod contextual {
	include!(concat!(env!("OUT_DIR"), "/contextual.rs"));
}

/// `start = e e` over the same conflict, with no Pratt rule involved — the shape that
/// makes error containment between two elements observable.
pub mod mini_seq {
	include!(concat!(env!("OUT_DIR"), "/mini_seq.rs"));
}

/// A rule pinned to its own lexer mode, closing immediately before a token from another
/// mode — the case where trailing-trivia placement and mode re-lexing interact.
pub mod mode_switch {
	pub mod trailing {
		include!(concat!(env!("OUT_DIR"), "/mode_switch_trailing.rs"));
	}
	pub mod split {
		include!(concat!(env!("OUT_DIR"), "/mode_switch_split.rs"));
	}
}

/// Two nested closes at one point, so a divided run is seen again by ancestors.
pub mod nested {
	include!(concat!(env!("OUT_DIR"), "/nested_split.rs"));
}

/// A line comment that stops before `\n`, so a CRLF break is lexed as two tokens.
pub mod crlf {
	include!(concat!(env!("OUT_DIR"), "/crlf.rs"));
}

/// Whitespace including U+2028 / U+2029, so a split policy must recognise them as breaks.
pub mod unicode_breaks {
	include!(concat!(env!("OUT_DIR"), "/unicode_breaks.rs"));
}

/// A nullable rule that can close before any source is consumed.
pub mod nullable {
	include!(concat!(env!("OUT_DIR"), "/nullable.rs"));
}

/// A Pratt product node closing at a boundary under `Trailing` — see
/// `tests/zero_width_close.rs`.
pub mod pratt_trailing {
	include!(concat!(env!("OUT_DIR"), "/pratt_trailing.rs"));
}

/// The greedy-optional shape (`;` as terminator vs. empty statement), pruned by a grammar-declared
/// `opt_greedy` — see `tests/greedy_opt.rs`.
pub mod greedy_opt {
	include!(concat!(env!("OUT_DIR"), "/greedy_opt.rs"));
}

/// `doc = opt(W) W` in both policies — greedy commits (a lone `w` errors), lazy falls back to ε
/// (a lone `w` parses). See `tests/opt_commit.rs`.
pub mod commit_greedy {
	include!(concat!(env!("OUT_DIR"), "/commit_greedy.rs"));
}
pub mod commit_lazy {
	include!(concat!(env!("OUT_DIR"), "/commit_lazy.rs"));
}

/// A pratt `cast` led whose tail is a rule with a nullable suffix — the `LedForm::Tail`
/// FOLLOW-seeding path (A7). See `tests/cast_follow.rs`.
pub mod cast_follow {
	include!(concat!(env!("OUT_DIR"), "/cast_follow.rs"));
}

/// The same cast, but the whole pratt is pinned to a non-default lexer mode (the A7 mode leak)
/// — see `tests/cast_mode.rs`.
pub mod cast_mode {
	include!(concat!(env!("OUT_DIR"), "/cast_mode.rs"));
}

/// A `name_slot` at a non-led position, with and without the slot — a name-fallback keyword
/// accepted outside the Pratt member led (A8). See `tests/name_slot.rs`.
pub mod name_slot {
	pub mod slot {
		include!(concat!(env!("OUT_DIR"), "/name_slot_slot.rs"));
	}
	pub mod plain {
		include!(concat!(env!("OUT_DIR"), "/name_slot_plain.rs"));
	}
}

/// A pratt operator built from an arbitrary token sequence (`infix_seq`, A9) — see
/// `tests/op_seq.rs`.
pub mod op_seq {
	include!(concat!(env!("OUT_DIR"), "/op_seq.rs"));
}

/// A pratt `optional_index` led (`T[]` vs `T[K]`) — the `OptionalIndexTail` peek. See
/// `tests/optional_index.rs`.
pub mod optional_index {
	include!(concat!(env!("OUT_DIR"), "/optional_index.rs"));
}

/// A plain zero-width break guard (`no_line_terminator`), with and without it — see
/// `tests/break_guard.rs`.
pub mod break_guard {
	pub mod guarded {
		include!(concat!(env!("OUT_DIR"), "/break_guard_guarded.rs"));
	}
	pub mod plain {
		include!(concat!(env!("OUT_DIR"), "/break_guard_plain.rs"));
	}
}

/// A negative lookahead (`not_followed_by_one_of`) in its pure form and composed with a break
/// escape, against the unguarded baseline — see `tests/assertions_extra.rs`.
pub mod follow_gated {
	pub mod plain {
		include!(concat!(env!("OUT_DIR"), "/follow_gated_plain.rs"));
	}
	pub mod pure {
		include!(concat!(env!("OUT_DIR"), "/follow_gated_pure.rs"));
	}
	pub mod escaped {
		include!(concat!(env!("OUT_DIR"), "/follow_gated_escaped.rs"));
	}
}

/// A two-token assertion (`not_when_followed_by`) — see `tests/assertions_extra.rs`.
pub mod two_token {
	pub mod guarded {
		include!(concat!(env!("OUT_DIR"), "/two_token_guarded.rs"));
	}
	pub mod plain {
		include!(concat!(env!("OUT_DIR"), "/two_token_plain.rs"));
	}
}

/// A break-sensitive postfix led (`postfix_no_break`) vs the plain one — see
/// `tests/restricted_led.rs`.
pub mod restricted_led {
	pub mod restricted {
		include!(concat!(env!("OUT_DIR"), "/restricted_led_restricted.rs"));
	}
	pub mod plain {
		include!(concat!(env!("OUT_DIR"), "/restricted_led_plain.rs"));
	}
}

/// An adjacency-gated postfix led (`postfix_guarded(adjacent_gap())`) vs the plain one — a led
/// carrying an arbitrary predicate. See `tests/adjacent_led.rs`.
pub mod adjacent_led {
	pub mod guarded {
		include!(concat!(env!("OUT_DIR"), "/adjacent_led_guarded.rs"));
	}
	pub mod plain {
		include!(concat!(env!("OUT_DIR"), "/adjacent_led_plain.rs"));
	}
}

/// A member-name keyword (`name_fallback`), accepted only in member position — see
/// `tests/member_fallback.rs`.
pub mod member_fallback {
	pub mod marked {
		include!(concat!(env!("OUT_DIR"), "/member_fallback_marked.rs"));
	}
	pub mod plain {
		include!(concat!(env!("OUT_DIR"), "/member_fallback_plain.rs"));
	}
}

/// A start-anchored token (`anchored_start`), matching only at offset 0 — see
/// `tests/lexer_guards.rs`.
pub mod start_anchor {
	pub mod anchored {
		include!(concat!(env!("OUT_DIR"), "/start_anchor_anchored.rs"));
	}
	pub mod plain {
		include!(concat!(env!("OUT_DIR"), "/start_anchor_plain.rs"));
	}
}

/// A bounded byte lookahead (`not_followed_by`) on the lexer — see `tests/lexer_guards.rs`.
pub mod byte_ahead {
	pub mod guarded {
		include!(concat!(env!("OUT_DIR"), "/byte_ahead_guarded.rs"));
	}
	pub mod plain {
		include!(concat!(env!("OUT_DIR"), "/byte_ahead_plain.rs"));
	}
}
