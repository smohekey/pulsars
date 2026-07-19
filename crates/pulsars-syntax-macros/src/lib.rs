use proc_macro::TokenStream;

mod error;
mod grammar;
mod literal;
mod modes;
mod regex;
mod token_kind;
mod variant_kind;

pub(crate) use self::{
	error::Error,
	literal::Literal,
	modes::Modes,
	regex::Regex,
	variant_kind::{get_variant_kind, VariantKind},
};

#[proc_macro_derive(
	TokenKind,
	attributes(language, regex, literal, error, eof, trivia, terminal_id)
)]
pub fn token_kind(input: TokenStream) -> TokenStream {
	match token_kind::derive_token_kind(input.into()) {
		Ok(tokens) => tokens,
		Err(error) => error.into_compile_error(),
	}
	.into()
}

#[proc_macro]
pub fn grammar(input: TokenStream) -> TokenStream {
	match grammar::grammar(input.into()) {
		Ok(tokens) => tokens,
		Err(error) => error.into_compile_error(),
	}
	.into()
}
