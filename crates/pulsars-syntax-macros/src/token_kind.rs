use std::{collections::BTreeMap, io::Write};

use flate2::{write::GzEncoder, Compression};
use proc_macro2::TokenStream;
use quote::quote;
use regex_automata::{
	dfa::{dense, StartKind},
	nfa::thompson,
	util::syntax,
};
use syn::{parse2, Error, Fields, Ident, ItemEnum, LitInt, Path, Result};

use crate::{get_variant_kind, VariantKind};

pub fn derive_token_kind(input: TokenStream) -> Result<TokenStream> {
	let item: ItemEnum = parse2(input).expect("DFA can only be derived for enums");
	let ident = &item.ident;
	let (impl_generics, type_generics, where_clause) = item.generics.split_for_impl();
	let mut eof: Option<Ident> = None;
	let mut error_variant: Option<Ident> = None;
	let mut mode_map = BTreeMap::<Ident, Vec<VariantKind>>::new();
	let mut name_arms: Vec<TokenStream> = Vec::new();
	let mut trivia_arms: Vec<TokenStream> = Vec::new();
	let mut terminal_id_arms: Vec<TokenStream> = Vec::new();
	let mut seen_ids: Vec<(String, u64)> = Vec::new();
	let mut from_terminal_id_arms: Vec<TokenStream> = Vec::new();
	let language = get_language(&item)?;

	for variant in item.variants.iter() {
		let variant_ident = &variant.ident;
		let variant_name = variant_ident.to_string();
		name_arms.push(quote! { Self::#variant_ident => #variant_name });

		if variant
			.attrs
			.iter()
			.any(|attr| attr.path().is_ident("trivia"))
		{
			trivia_arms.push(quote! { Self::#variant_ident });
		}

		// `#[terminal_id(N)]` — the parse-table terminal id this kind corresponds to.
		// Ids are assigned when the grammar is compiled, so the derive cannot infer them;
		// a hand-written language that wants to serialize must state them, and one that
		// doesn't simply omits them and falls through to the `None` trait default.
		if let Some(attr) = variant
			.attrs
			.iter()
			.find(|attr| attr.path().is_ident("terminal_id"))
		{
			let id: LitInt = attr.parse_args()?;
			let value: u64 = id.base10_parse()?;
			// Two variants sharing an id is silently lossy rather than merely redundant:
			// both serialize to it, but the inverse match resolves it to whichever came
			// first, so the second kind changes identity across a round trip — and two
			// different trees can take the same content address. Reject it here; the
			// generated code would otherwise only warn about an unreachable pattern.
			if let Some((first, _)) = seen_ids.iter().find(|(_, v)| *v == value) {
				return Err(Error::new_spanned(
					attr,
					format!("duplicate `terminal_id({value})`: already used by `{first}`"),
				));
			}
			seen_ids.push((variant_ident.to_string(), value));
			terminal_id_arms.push(quote! { Self::#variant_ident => #id });
			from_terminal_id_arms.push(quote! { #id => Self::#variant_ident });
		}

		match variant.fields {
			Fields::Unit => {
				let variant_kind = get_variant_kind(variant)?;

				match &variant_kind {
					VariantKind::Eof(ident) => eof = Some(ident.clone()),
					VariantKind::Error(error_ident, error) => {
						error_variant = Some(error_ident.clone());
						for mode in error.modes().iter().cloned() {
							mode_map.entry(mode).or_default().push(variant_kind.clone());
						}
					}
					VariantKind::Literal(_ident, literal) => {
						for mode in literal.modes().iter().cloned() {
							mode_map.entry(mode).or_default().push(variant_kind.clone());
						}
					}
					VariantKind::Regex(_ident, regex) => {
						for mode in regex.modes().iter().cloned() {
							mode_map.entry(mode).or_default().push(variant_kind.clone());
						}
					}
				}
			}
			Fields::Unnamed(_) => {
				return Err(Error::new_spanned(
					variant,
					"Unnamed field variants are not supported.",
				));
			}
			Fields::Named(_) => {
				return Err(Error::new_spanned(
					variant,
					"Named field variants are not supported.",
				));
			}
		}
	}

	let mut mode_structs: Vec<TokenStream> = Vec::new();
	let mut default_mode = Some(quote! { () });

	for (mode_ident, kinds) in mode_map.iter() {
		let (bytes, to_kind_arms) = derive_mode_dfa(&item, kinds)?;

		let length = bytes.len();

		mode_structs.push(quote! {
			pub struct #mode_ident;

			impl #impl_generics ::pulsars_syntax::TokenMode for #mode_ident {
				type Language = #language;

				fn dfa() -> &'static ::pulsars_syntax::__reexported::regex_automata::dfa::dense::DFA<&'static [u32]> {
					static COMPRESSED_BYTES: [u8; #length] = [#(#bytes),*];
					static BYTES: ::std::sync::LazyLock<Vec<u8>> = ::std::sync::LazyLock::new(|| {
						use ::std::io::Write;

						let buffer = ::pulsars_syntax::__reexported::maligned::align_first::<u8, ::pulsars_syntax::__reexported::maligned::A32>(#length);
						let mut decoder = ::pulsars_syntax::__reexported::flate2::write::GzDecoder::new(buffer);

						decoder.write_all(&COMPRESSED_BYTES).unwrap();
						decoder.finish().unwrap()
					});
					static DFA: ::std::sync::LazyLock<::pulsars_syntax::__reexported::regex_automata::dfa::dense::DFA<&'static [u32]>> = ::std::sync::LazyLock::new(|| {
						unsafe { ::pulsars_syntax::__reexported::regex_automata::dfa::dense::DFA::from_bytes_unchecked(&BYTES).unwrap().0 }
					});

					&DFA
				}

				fn to_kind(value: u32) -> <Self::Language as ::pulsars_syntax::Language>::TokenKind {
					match value  {
						#(#to_kind_arms)*
						_ => unreachable!()
					}
				}
			}
		});

		if mode_ident.to_string().as_str() == "Default" {
			default_mode = Some(quote! { #mode_ident });
		}
	}

	let eof = eof.ok_or_else(|| Error::new_spanned(&item, "a `#[eof]` variant is required"))?;
	let error_variant =
		error_variant.ok_or_else(|| Error::new_spanned(&item, "an `#[error]` variant is required"))?;

	// Override `is_trivia` only when some variant is marked `#[trivia]`; otherwise the
	// trait default (false) stands.
	let is_trivia_fn = if trivia_arms.is_empty() {
		quote! {}
	} else {
		quote! {
			fn is_trivia(&self) -> bool {
				::core::matches!(self, #(#trivia_arms)|*)
			}
		}
	};

	// Both directions of the id map, emitted only when some variant declares an id.
	let terminal_id_fns = if terminal_id_arms.is_empty() {
		quote! {}
	} else {
		quote! {
			fn terminal_id(&self) -> ::core::option::Option<usize> {
				::core::option::Option::Some(match self {
					#(#terminal_id_arms,)*
					_ => return ::core::option::Option::None,
				})
			}

			fn from_terminal_id(id: usize) -> ::core::option::Option<Self> {
				::core::option::Option::Some(match id {
					#(#from_terminal_id_arms,)*
					_ => return ::core::option::Option::None,
				})
			}
		}
	};

	Ok(quote! {
		#(#mode_structs)*

		impl #impl_generics pulsars_syntax::TokenKind for #ident #type_generics #where_clause {
			type Language = #language;
			type DefaultMode = #default_mode;

			fn eof() -> Self {
				Self::#eof
			}

			fn error() -> Self {
				Self::#error_variant
			}

			fn name(&self) -> &'static str {
				match self {
					#(#name_arms,)*
				}
			}

			#is_trivia_fn

			#terminal_id_fns
		}
	})
}

fn get_language(item: &ItemEnum) -> syn::Result<Path> {
	item
		.attrs
		.iter()
		.find(|attr| attr.path().is_ident("language"))
		.map(|v| v.parse_args::<Path>())
		.unwrap_or_else(|| {
			Err(syn::Error::new_spanned(
				item,
				"language attribute not found",
			))
		})
}

fn derive_mode_dfa(
	item: &ItemEnum,
	kinds: &Vec<VariantKind>,
) -> syn::Result<(Vec<u8>, Vec<TokenStream>)> {
	let ident = &item.ident;
	let mut patterns: Vec<String> = Vec::new();
	let mut to_u32_arms: Vec<TokenStream> = Vec::new();

	let mut index = 0u32;
	for kind in kinds.iter() {
		match kind {
			VariantKind::Eof(_) => (),
			VariantKind::Error(_, _) => (),
			VariantKind::Literal(variant_ident, literal) => {
				patterns.push(regex::escape(literal.value().as_str()));
				to_u32_arms.push(quote! { #index => #ident::#variant_ident, });

				index += 1;
			}
			VariantKind::Regex(variant_ident, regex) => {
				patterns.push(regex.value());
				to_u32_arms.push(quote! { #index => #ident::#variant_ident, });

				index += 1;
			}
		}
	}

	match dense::Builder::new()
		.configure(dense::Config::new().start_kind(StartKind::Anchored))
		.syntax(syntax::Config::new().unicode(true).utf8(true))
		.thompson(thompson::Config::new().shrink(true).utf8(true))
		.build_many(&patterns)
	{
		Ok(dfa) => {
			let (bytes, padding) = dfa.to_bytes_little_endian();
			let bytes = &bytes[padding..];

			let mut encoder = GzEncoder::new(Vec::new(), Compression::best());

			encoder
				.write_all(bytes)
				.map_err(|_| syn::Error::new_spanned(item, "Couldn't compress dfa"))?;

			let buffer = encoder.finish().map_err(|error| {
				syn::Error::new_spanned(item, format!("Couldn't compress dfa: {}", error))
			})?;

			Ok((buffer, to_u32_arms))
		}
		Err(error) => Err(syn::Error::new_spanned(
			item,
			format!("Couldn't build DFA {:?}", error),
		)),
	}
}

#[cfg(test)]
mod tests {
	use quote::quote;

	/// Two variants sharing a `terminal_id` is silently lossy: both serialize to it and
	/// the inverse resolves to the first, so the second kind changes identity across a
	/// round trip. The generated code would only warn about an unreachable pattern, so
	/// the derive has to reject it outright.
	#[test]
	fn duplicate_terminal_ids_are_rejected() {
		let input = quote! {
			#[language(Dup)]
			enum DupToken {
				#[literal("a")] #[terminal_id(0)] A,
				#[literal("b")] #[terminal_id(0)] B,
				#[eof] Eof,
				#[error] Error,
			}
		};

		let error = super::derive_token_kind(input).expect_err("duplicate id must not compile");
		let message = error.to_string();
		assert!(
			message.contains("duplicate") && message.contains('A'),
			"the message should name the earlier variant: {message}"
		);
	}

	#[test]
	fn distinct_terminal_ids_are_accepted() {
		let input = quote! {
			#[language(Ok)]
			enum OkToken {
				#[literal("a")] #[terminal_id(0)] A,
				#[literal("b")] #[terminal_id(1)] B,
				#[eof] Eof,
				#[error] Error,
			}
		};

		assert!(super::derive_token_kind(input).is_ok());
	}
}
