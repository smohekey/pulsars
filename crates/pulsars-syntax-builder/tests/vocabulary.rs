//! Guards this crate's vocabulary.
//!
//! `pulsars-syntax-builder` is a general-purpose parser generator. It must contain nothing
//! specific to any one language — not in behaviour, not in public API names, and not in
//! comments or rustdoc. A citation in a comment is not inert: it gets read back later as
//! authority for a design decision, and then the leak *is* the reasoning.
//!
//! Every site that violates this today is listed in `tests/vocabulary_allowlist.txt`. That
//! file is a debt baseline, not a permission slip: it may only ever shrink. Adding a new
//! violation fails this test, and so does leaving a stale entry behind after a fix, which
//! keeps the list honest as the debt is paid down.
//!
//! To re-baseline after removing sites:
//!
//! ```text
//! UPDATE_VOCABULARY_ALLOWLIST=1 cargo test -p pulsars-syntax-builder --test vocabulary
//! ```

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Terms that name a specific language, or belong to one language's specification.
///
/// Matched case-insensitively as a plain substring. Generic parser vocabulary is
/// deliberately absent: `identifier`, `postfix`, `statement`, `regex`, `strict` and
/// `newline` all describe the machinery itself and are legal.
const BANNED_SUBSTRINGS: &[&str] = &[
	"ecmascript",
	"ecma-262",
	"javascript",
	"typescript",
	"lineterminator",
	"line terminator",
	"line_terminator",
	"line-terminator",
	"babel",
	"test262",
	"sloppy",
	"hashbang",
	"shebang",
	"§",
];

/// Terms short enough to appear inside unrelated words, so they must match whole.
///
/// Matched case-insensitively, but only when not adjoined by another word character —
/// otherwise `asi` would fire on `basis` and `js` on unrelated identifiers.
const BANNED_WORDS: &[&str] = &["asi", "js", "jsx", "ts", "tsx", "oxc"];

fn is_word_char(c: char) -> bool {
	c.is_alphanumeric() || c == '_'
}

/// Whether `needle` occurs in `haystack` (already lowercased) bounded by non-word characters.
fn contains_word(haystack: &str, needle: &str) -> bool {
	haystack.match_indices(needle).any(|(at, _)| {
		let before_ok = haystack[..at]
			.chars()
			.next_back()
			.is_none_or(|c| !is_word_char(c));
		let after_ok = haystack[at + needle.len()..]
			.chars()
			.next()
			.is_none_or(|c| !is_word_char(c));
		before_ok && after_ok
	})
}

/// The banned terms present in a single line, if any.
fn violations_in(line: &str) -> Vec<&'static str> {
	let lowered = line.to_lowercase();

	let substrings = BANNED_SUBSTRINGS
		.iter()
		.filter(|term| lowered.contains(**term));
	let words = BANNED_WORDS
		.iter()
		.filter(|term| contains_word(&lowered, term));

	substrings.chain(words).copied().collect()
}

/// Every `.rs` file under `dir`, recursively, in a stable order.
fn rust_sources(dir: &Path) -> Vec<PathBuf> {
	let mut found = Vec::new();
	let mut pending = vec![dir.to_path_buf()];

	while let Some(next) = pending.pop() {
		let entries = fs::read_dir(&next).unwrap_or_else(|e| panic!("reading {}: {e}", next.display()));

		for entry in entries {
			let path = entry.expect("reading a directory entry").path();

			if path.is_dir() {
				pending.push(path);
			} else if path.extension().is_some_and(|ext| ext == "rs") {
				found.push(path);
			}
		}
	}

	found.sort();
	found
}

/// A violation keyed the way the baseline records it: by file and by the offending text,
/// never by line number — line numbers churn on every unrelated edit above them.
///
/// The value is a count, so a file may legitimately hold the same offending line twice.
type Baseline = BTreeMap<(String, String), usize>;

fn scan(src: &Path) -> Baseline {
	let mut found = Baseline::new();

	for path in rust_sources(src) {
		let relative = path
			.strip_prefix(src.parent().expect("src has a parent"))
			.expect("path came from src")
			.to_string_lossy()
			.replace('\\', "/");

		let text =
			fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));

		for line in text.lines() {
			if violations_in(line).is_empty() {
				continue;
			}

			*found
				.entry((relative.clone(), line.trim().to_string()))
				.or_default() += 1;
		}
	}

	found
}

fn render(baseline: &Baseline) -> String {
	let mut out = String::new();

	for ((file, line), count) in baseline {
		for _ in 0..*count {
			out.push_str(file);
			out.push('\t');
			out.push_str(line);
			out.push('\n');
		}
	}

	out
}

fn parse(text: &str) -> Baseline {
	let mut baseline = Baseline::new();

	for entry in text.lines() {
		if entry.trim().is_empty() || entry.starts_with('#') {
			continue;
		}

		let (file, line) = entry
			.split_once('\t')
			.unwrap_or_else(|| panic!("allowlist entry lacks a tab: {entry}"));

		*baseline
			.entry((file.to_string(), line.to_string()))
			.or_default() += 1;
	}

	baseline
}

#[test]
fn no_language_specific_vocabulary() {
	let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
	let allowlist_path = crate_root.join("tests/vocabulary_allowlist.txt");

	let found = scan(&crate_root.join("src"));

	if std::env::var_os("UPDATE_VOCABULARY_ALLOWLIST").is_some() {
		fs::write(&allowlist_path, render(&found)).expect("writing the allowlist");
		return;
	}

	let allowed = parse(&fs::read_to_string(&allowlist_path).expect("reading the allowlist"));

	let mut added = Vec::new();
	let mut stale = Vec::new();

	for (key, count) in &found {
		let permitted = allowed.get(key).copied().unwrap_or(0);

		for _ in permitted..*count {
			added.push(key);
		}
	}

	for (key, count) in &allowed {
		let still_present = found.get(key).copied().unwrap_or(0);

		for _ in still_present..*count {
			stale.push(key);
		}
	}

	if added.is_empty() && stale.is_empty() {
		return;
	}

	let mut report = String::new();

	if !added.is_empty() {
		report.push_str("\nThis crate is language-agnostic; these lines name a specific language:\n\n");

		for (file, line) in &added {
			let terms = violations_in(line).join(", ");
			report.push_str(&format!("  {file}\n    {line}\n    ^ {terms}\n\n"));
		}
	}

	if !stale.is_empty() {
		report.push_str("\nThese allowlist entries no longer match any source line. Delete them —\n");
		report.push_str("the baseline only shrinks, and a stale entry hides a future regression:\n\n");

		for (file, line) in &stale {
			report.push_str(&format!("  {file}\n    {line}\n\n"));
		}
	}

	report.push_str("Re-baseline with:\n");
	report.push_str(
		"  UPDATE_VOCABULARY_ALLOWLIST=1 cargo test -p pulsars-syntax-builder --test vocabulary\n",
	);

	panic!("{report}");
}
