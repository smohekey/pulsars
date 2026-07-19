//! Differential test: the two parser implementations must agree.
//!
//! `pulsars-syntax` contains two parsers for the same grammar semantics. The
//! **forking** byte-lockstep driver (`driver.rs`) is what `parse` runs. The
//! **deterministic** LL(1) PDA (`ParseTable::drive`) is superseded and reachable only
//! from `ParseTable::parse` over a fixed id stream — but it is a genuine second
//! implementation, and therefore a free oracle.
//!
//! They have diverged before: until recently the superseded PDA diagnosed a truncated
//! Pratt operand (`1 +`, `f(`) correctly and the live driver silently accepted it. That
//! went unnoticed because nothing compared them. This does.
//!
//! Scope: the id-stream path lexes in one fixed mode and drops trivia, so this harness
//! is only meaningful for a single-mode grammar. Arithmetic is one.

use pulsars_arithmetic::{rule_kind, table, token_id, Arithmetic};
use pulsars_syntax::{token_ids, Cursor, Event, ParseTable};

/// The node-kind shape with tokens dropped: what both parsers should agree on.
/// Tokens are excluded because the id stream has no trivia while the tree keeps it —
/// structure is the comparable part.
fn shape_from_tree(cursor: &Cursor<Arithmetic>) -> String {
	if cursor.is_token() {
		return String::new();
	}
	let kids: Vec<String> = cursor
		.children()
		.iter()
		.filter(|c| !c.is_token())
		.map(shape_from_tree)
		.collect();
	let kind = normalize(cursor.kind());
	if kids.is_empty() {
		kind
	} else {
		format!("{}({})", kind, kids.join(","))
	}
}

/// The same shape, folded out of the deterministic driver's event log. `EventDriver`
/// inserts `Open` directly rather than emitting `OpenAt`, so a plain stack suffices.
fn shape_from_events(events: &[Event], table: &ParseTable) -> String {
	// Each stack level accumulates the shapes of its child nodes.
	let mut stack: Vec<(String, Vec<String>)> = Vec::new();
	let mut roots: Vec<String> = Vec::new();

	for event in events {
		match event {
			Event::Open(rule) => {
				let name = normalize(table.rule_names.get(*rule).map_or("?", String::as_str));
				stack.push((name, Vec::new()));
			}
			Event::OpenError => stack.push(("!error".to_owned(), Vec::new())),
			Event::Close => {
				let (name, kids) = stack.pop().expect("balanced event stream");
				let shape = if kids.is_empty() {
					name
				} else {
					format!("{}({})", name, kids.join(","))
				};
				match stack.last_mut() {
					Some((_, parent)) => parent.push(shape),
					None => roots.push(shape),
				}
			}
			// Tokens, climb markers and diagnostics carry no node structure.
			Event::Advance { .. } | Event::Diagnostic(_) | Event::Marker | Event::MarkerEnd => {}
			// Only the forking driver emits these; the deterministic one inserts `Open`.
			Event::OpenAt(..) | Event::OpenAtMarker(..) => {
				unreachable!("the deterministic driver does not emit retroactive opens")
			}
		}
	}

	roots.join(",")
}

/// Error nodes are named differently by the two paths (`OpenError` vs the language's
/// `Error` syntax kind); fold them to one token so the comparison is about structure.
fn normalize(kind: &str) -> String {
	if kind.eq_ignore_ascii_case("error") {
		"!error".to_owned()
	} else {
		kind.to_owned()
	}
}

/// Run both parsers over `source` and return `(forking, deterministic)` shapes and
/// whether each reported any diagnostic.
fn both(table: &ParseTable, source: &str) -> ((String, bool), (String, bool)) {
	let (tree, forking_diagnostics) =
		pulsars_syntax::parse::<Arithmetic, _, _>(table, source, token_id, rule_kind);
	assert_eq!(tree.text(), source, "the forking driver must stay lossless");

	let ids = token_ids::<Arithmetic, _>(table, source, 0, token_id);
	let events = table.parse(ids);
	let deterministic_diagnostics = events.iter().any(|e| matches!(e, Event::Diagnostic(_)));

	(
		(
			shape_from_tree(&tree.cursor()),
			!forking_diagnostics.is_empty(),
		),
		(shape_from_events(&events, table), deterministic_diagnostics),
	)
}

/// Inputs both parsers must handle identically — the whole grammar, well-formed.
const VALID: &[&str] = &[
	"42",
	"1+2*3",
	"1*2+3",
	"10-2-3",
	"1 / 2 / 3",
	"(1+2)*3",
	"~5",
	"5!",
	"~5! + 1",
	"a ? b : c",
	"a ? b : c ? d : e",
	"f(1, 2, 3)",
	"f()",
	"a[1]",
	"a.b.c",
	"f(a)[0].b ? ~x! : 1 + 2",
	"~(a + b)!",
	"f(g(h(1)))",
	"a[b[c]]",
	"1 + 2 * 3 - 4 / 5",
	// Deeper nesting and every operator interleaved, to widen the prefix sweep below.
	"f(a ? b : c, ~d!, e[0].g)",
	"((((1))))",
	"a.b[c].d(e)",
	"~~~1",
	"1!!!",
	"f(1)(2)(3)",
	"a[1][2][3]",
	"1 ? f(2) : a[3].b",
	"(a ? b : c) + (d ? e : f)",
	"~f(a)! * (b.c[d] - 1)",
];

/// Malformed inputs. Both parsers recover rather than reject, so both must still agree
/// on *whether* the input was bad — the class of divergence this test exists for.
const MALFORMED: &[&str] = &[
	"1 +", "1 -", "~", "f(", "f(1,", "a.", "1 ? 2 :", "a[", "1 ?", "(1 + 2", "1 + * 2", "1 2", "+",
	"", "((", "a..b", "f(,)",
];

#[test]
fn both_parsers_agree_on_well_formed_input() {
	let table = table();

	for source in VALID {
		let ((forking, forking_bad), (deterministic, deterministic_bad)) = both(&table, source);

		assert_eq!(
			forking, deterministic,
			"parsers disagree on the shape of {source:?}"
		);
		assert!(
			!forking_bad && !deterministic_bad,
			"{source:?} is well-formed but was diagnosed (forking={forking_bad}, deterministic={deterministic_bad})"
		);
	}
}

#[test]
fn both_parsers_agree_on_whether_input_is_malformed() {
	let table = table();

	for source in MALFORMED {
		let ((_, forking_bad), (_, deterministic_bad)) = both(&table, source);

		assert_eq!(
			forking_bad, deterministic_bad,
			"parsers disagree on whether {source:?} is malformed \
			 (forking={forking_bad}, deterministic={deterministic_bad})"
		);
	}
}

#[test]
fn both_parsers_agree_on_every_truncation_of_every_valid_input() {
	// A generated corpus: every prefix of every valid expression. Truncation is where
	// the two recovery strategies are most likely to part company — it is exactly how
	// the Pratt diagnostic gap was found — and a prefix is trivially known to be
	// incomplete, so "both agree it is malformed" is a real invariant rather than a
	// guess.
	//
	// Shapes are *not* compared here: recovery structure is implementation-defined, and
	// two parsers may reasonably build different trees from the same broken input. What
	// they must not disagree on is whether the input was broken at all.
	let table = table();
	let mut checked = 0;

	for source in VALID {
		for end in 1..source.len() {
			if !source.is_char_boundary(end) {
				continue;
			}
			let prefix = &source[..end];
			// A prefix can happen to be valid on its own (`f(1, 2, 3)` → `f`), which is
			// fine — the parsers still have to agree about it.
			let ((_, forking_bad), (_, deterministic_bad)) = both(&table, prefix);

			assert_eq!(
				forking_bad, deterministic_bad,
				"parsers disagree on whether {prefix:?} (prefix of {source:?}) is malformed \
				 (forking={forking_bad}, deterministic={deterministic_bad})"
			);
			checked += 1;
		}
	}

	assert!(
		checked > 100,
		"expected a substantial corpus, got {checked}"
	);
}

/// Every single-edit mutation of `source`: delete, duplicate, or swap a character, and
/// substitute each position with each character the grammar can lex.
///
/// Deterministic rather than random, so a failure is reproducible from the seed alone
/// and the corpus does not drift between runs.
fn mutations(source: &str) -> Vec<String> {
	// Every character class the lexer recognises, plus a space. Substituting from this
	// set produces inputs that *lex* cleanly and fail (or not) at the parser — which is
	// where the two implementations can disagree. Random bytes would mostly be rejected
	// by the lexer and test nothing.
	const ALPHABET: &[char] = &[
		'(', ')', '[', ']', '.', ',', '?', ':', '+', '-', '*', '/', '!', '~', '1', 'a', ' ',
	];

	let chars: Vec<char> = source.chars().collect();
	let mut out = Vec::new();

	for i in 0..chars.len() {
		let mut deleted = chars.clone();
		deleted.remove(i);
		out.push(deleted.into_iter().collect());

		let mut duplicated = chars.clone();
		duplicated.insert(i, chars[i]);
		out.push(duplicated.into_iter().collect());

		if i + 1 < chars.len() {
			let mut swapped = chars.clone();
			swapped.swap(i, i + 1);
			out.push(swapped.into_iter().collect());
		}

		for &c in ALPHABET {
			if c != chars[i] {
				let mut substituted = chars.clone();
				substituted[i] = c;
				out.push(substituted.into_iter().collect());
			}
		}
	}

	out
}

#[test]
fn both_parsers_agree_across_single_edit_mutations() {
	// The truncation sweep only ever removes a *suffix*. These edits perturb the middle:
	// unbalanced brackets, doubled operators, transposed punctuation — the shapes a real
	// broken file has. As with truncations, only malformed-ness is compared; recovery
	// structure is implementation-defined.
	let table = table();
	let (mut clean, mut malformed) = (0, 0);

	for source in VALID {
		for mutant in mutations(source) {
			let ((_, forking_bad), (_, deterministic_bad)) = both(&table, &mutant);

			assert_eq!(
				forking_bad, deterministic_bad,
				"parsers disagree on whether {mutant:?} is malformed \
				 (mutated from {source:?}; forking={forking_bad}, deterministic={deterministic_bad})"
			);
			if forking_bad {
				malformed += 1;
			} else {
				clean += 1;
			}
		}
	}

	let checked = clean + malformed;
	assert!(checked > 5_000, "expected a large corpus, got {checked}");

	// Non-vacuity: a corpus of pure garbage would agree trivially, since both parsers
	// would reject everything. The interesting cases are the edits that leave the input
	// *valid* — those are where an over-eager diagnostic would show up. If a future
	// change to the alphabet or seeds collapses either side, this fails rather than
	// quietly becoming a no-op.
	assert!(
		clean > checked / 50 && malformed > checked / 50,
		"corpus is degenerate: {clean} clean vs {malformed} malformed of {checked}"
	);
}
