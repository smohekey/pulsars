use syn::{parse::Parse, Ident, Result, Variant};

use crate::{Error, Literal, Regex};

#[derive(Clone)]
pub enum VariantKind {
	Eof(Ident),
	Error(Ident, Error),
	Literal(Ident, Literal),
	Regex(Ident, Regex),
}

pub(crate) fn get_variant_kind(variant: &Variant) -> Result<VariantKind> {
	let mut eof: Option<Ident> = None;
	let mut error: Option<Error> = None;
	let mut literal: Option<Literal> = None;
	let mut regex: Option<Regex> = None;

	for attr in variant.attrs.iter() {
		if let Some(ident) = attr.path().get_ident() {
			match ident.to_string().as_str() {
				"eof" => eof = Some(variant.ident.clone()),
				"error" => {
					error = Some(match &attr.meta {
						syn::Meta::Path(_) => Default::default(),
						syn::Meta::List(meta_list) => meta_list.parse_args_with(<Error as Parse>::parse)?,
						syn::Meta::NameValue(_) => {
							return Err(syn::Error::new_spanned(variant, "Invalid error attribute"));
						}
					})
				}
				"literal" => literal = Some(attr.parse_args()?),
				"regex" => regex = Some(attr.parse_args()?),
				_ => (),
			}
		}
	}

	match (eof, error, literal, regex) {
		(Some(ident), None, None, None) => Ok(VariantKind::Eof(ident)),
		(None, Some(value), None, None) => Ok(VariantKind::Error(variant.ident.clone(), value)),
		(None, None, Some(value), None) => Ok(VariantKind::Literal(variant.ident.clone(), value)),
		(None, None, None, Some(value)) => Ok(VariantKind::Regex(variant.ident.clone(), value)),
		(None, None, None, None) => Err(syn::Error::new_spanned(
			variant,
			"Expected one of eof, error, regex, or literal.",
		)),
		_ => Err(syn::Error::new_spanned(
			variant,
			"Expect only one of eof, error, regex, or literal.",
		)),
	}
}
