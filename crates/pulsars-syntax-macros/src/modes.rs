use quote::format_ident;
use syn::{
	bracketed,
	parse::{Parse, ParseStream},
	punctuated::Punctuated,
	token::{Bracket, Comma},
	Ident, Result,
};

#[derive(Clone, Debug)]
pub struct Modes(Vec<Ident>);

impl Default for Modes {
	fn default() -> Self {
		Self(vec![format_ident!("Default")])
	}
}

impl Modes {
	pub fn iter(&self) -> impl Iterator<Item = &Ident> {
		self.0.iter()
	}
}

fn include_default(mut modes: Vec<Ident>) -> Vec<Ident> {
	if modes.is_empty() || !modes.iter().any(|v| v.to_string().as_str() == "Default") {
		modes.push(format_ident!("Default"));
	}

	modes
}

impl Parse for Modes {
	fn parse(input: ParseStream) -> Result<Self> {
		Ok(Self(include_default(if input.peek(Comma) {
			let _: Comma = input.parse()?;

			if input.peek(Bracket) {
				let content;

				bracketed!(content in input);

				Punctuated::<Ident, Comma>::parse_terminated(&content).map(|v| v.into_iter().collect())?
			} else if input.peek(Ident) {
				vec![input.parse()?]
			} else {
				vec![]
			}
		} else {
			vec![]
		})))
	}
}
