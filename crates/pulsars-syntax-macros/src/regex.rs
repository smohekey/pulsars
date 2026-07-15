use syn::{
	parse::{Parse, ParseStream},
	LitStr, Result,
};

use crate::Modes;

#[derive(Clone)]
pub struct Regex(LitStr, Modes);

impl Regex {
	pub fn value(&self) -> String {
		self.0.value()
	}

	pub fn modes(&self) -> &Modes {
		&self.1
	}
}

impl Parse for Regex {
	fn parse(input: ParseStream) -> Result<Self> {
		Ok(Self(input.parse()?, input.parse()?))
	}
}
