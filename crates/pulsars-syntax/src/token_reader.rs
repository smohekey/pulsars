use std::marker::PhantomData;

use regex_automata::{dfa::Automaton, Anchored, Input, MatchError};

use crate::{Cache, Language, Source, Token, TokenKind};

#[derive(Clone, Debug)]
pub struct TokenReader<'source, L>
where
	L: Language + ?Sized,
{
	// Hold the bytes directly (not the `Source`) so token texts borrow the
	// underlying source for `'source`, independent of how long the `&Source`
	// passed to `new` lives.
	bytes: &'source [u8],
	offset: usize,
	_phantom: PhantomData<L>,
}

impl<'source, L> TokenReader<'source, L>
where
	L: Language + ?Sized,
{
	pub fn new(source: &Source<'source>) -> Self {
		Self {
			bytes: source.value(),
			offset: 0,
			_phantom: PhantomData,
		}
	}

	/// Current byte position in the source.
	pub fn offset(&self) -> usize {
		self.offset
	}

	/// Rewind/seek to a byte position — used to re-lex a token in a different
	/// mode after the parser changes lexer mode.
	pub fn set_offset(&mut self, offset: usize) {
		self.offset = offset;
	}

	/// Lex the next token in lexer `mode` (0 is the default mode), interning it
	/// into `cache` as a green [`Token`] leaf (returned with its structural hash).
	/// The leaf owns its text, so the result is lifetime-free and identical tokens
	/// share one `Arc` — the substrate incremental re-lexing diffs against.
	pub fn next_in_mode(
		&mut self,
		mode: usize,
		cache: &mut Cache<L>,
	) -> Result<Option<(u64, Token<L>)>, MatchError> {
		let bytes = self.bytes;
		let start = self.offset;

		if start >= bytes.len() {
			return Ok(None);
		}

		let dfa = <L::TokenKind as TokenKind>::mode_dfa(mode);

		// The longest anchored match in `bytes[start..limit]`. `limit` starts at the end of
		// input and shrinks when a match is vetoed by a `[no following X]` constraint
		// (e.g. JS `?.` before a digit), so the lexer falls back to a shorter token.
		let mut limit = bytes.len();
		let last_match = loop {
			let haystack = &bytes[start..limit];
			let mut state = dfa.start_state_forward(&Input::new(haystack).anchored(Anchored::Yes))?;

			// `(pattern_id, absolute_end_offset)` of the longest match seen so far.
			//
			// regex-automata DFAs delay matches by one byte: a match is *reported*
			// after consuming the byte past its end, so when `is_match_state` is true
			// having just consumed the byte at relative index `i`, the match ends at
			// `start + i` (that byte is the lookahead, not part of the match). The
			// final byte's match is reported via `next_eoi_state`.
			let mut m: Option<(u32, usize)> = None;

			for (i, &b) in haystack.iter().enumerate() {
				state = dfa.next_state(state, b);

				if dfa.is_special_state(state) {
					if dfa.is_match_state(state) {
						m = Some((dfa.match_pattern(state, 0).as_u32(), start + i));
					} else if dfa.is_dead_state(state) {
						break;
					} else if dfa.is_quit_state(state) {
						if m.is_some() {
							break;
						}
						return Err(MatchError::quit(b, i));
					}
				}
			}

			state = dfa.next_eoi_state(state);
			if dfa.is_match_state(state) {
				m = Some((dfa.match_pattern(state, 0).as_u32(), limit));
			}

			// Veto a match whose immediately-following byte is forbidden for its kind, and
			// retry bounded to one byte shorter (so the next-longest token is found).
			if let Some((pattern, end)) = m {
				let kind = <L::TokenKind as TokenKind>::mode_to_kind(mode, pattern);
				let forbidden = kind.forbidden_following();
				if !forbidden.is_empty() && end < bytes.len() && end > start {
					let next = bytes[end];
					if forbidden.iter().any(|&(lo, hi)| lo <= next && next <= hi) {
						limit = end - 1;
						continue;
					}
				}
			}
			break m;
		};

		// A start-anchored kind (e.g. the `#!` hashbang, §12.5) is only a token at byte offset 0;
		// at any other start it is not a match. Mirrors `ByteLexer::finalize` so the two lexers
		// agree (see the `byte_lexer_matches_token_reader_in_each_mode` test).
		let resolved = last_match.and_then(|(pattern, end)| {
			let kind = <L::TokenKind as TokenKind>::mode_to_kind(mode, pattern);
			(!kind.is_start_anchored() || start == 0).then_some((kind, end))
		});
		match resolved {
			Some((kind, end)) => {
				self.offset = end;
				let text = unsafe { str::from_utf8_unchecked(&bytes[start..end]) };
				Ok(Some(cache.token(kind, text)))
			}
			None => {
				// No terminal matched at `start`: emit a one-character error token
				// (so lexing stays lossless) and advance past it. The parser skips
				// and wraps it, with a diagnostic.
				let len = utf8_char_len(bytes[start]).min(bytes.len() - start);
				let end = start + len;
				self.offset = end;
				let text = unsafe { str::from_utf8_unchecked(&bytes[start..end]) };
				Ok(Some(
					cache.token(<L::TokenKind as TokenKind>::error(), text),
				))
			}
		}
	}

	/// Lex the next token in the default mode.
	pub fn next(&mut self, cache: &mut Cache<L>) -> Result<Option<(u64, Token<L>)>, MatchError> {
		self.next_in_mode(0, cache)
	}
}

/// Length in bytes of the UTF-8 character starting with `lead` (1–4). Inputs are
/// valid UTF-8 and the lexer stays char-aligned, so `lead` is always a leading
/// byte.
fn utf8_char_len(lead: u8) -> usize {
	if lead < 0x80 {
		1
	} else if lead < 0xE0 {
		2
	} else if lead < 0xF0 {
		3
	} else {
		4
	}
}
