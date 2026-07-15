use crate::{SyntaxKind, TokenKind};

pub trait Language {
	type TokenKind: TokenKind<Language = Self>;
	type SyntaxKind: SyntaxKind<Language = Self>;
}
