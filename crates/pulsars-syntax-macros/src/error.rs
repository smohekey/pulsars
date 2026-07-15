use syn::{
	parse::{Parse, ParseStream},
	Result,
};

use crate::Modes;

#[derive(Clone, Debug, Default)]
pub struct Error(Modes);

impl Error {
	pub fn modes(&self) -> &Modes {
		&self.0
	}
}

impl Parse for Error {
	fn parse(input: ParseStream) -> Result<Self> {
		Ok(Self(input.parse()?))
	}
}
