use std::collections::{HashMap, HashSet};

use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};
use sha2::{Digest, Sha256};

use crate::{
	Cardinality, CategoryDefinition, FailurePolicy, Field, FieldValue, Hir, HirGenerateError,
	NoMatchPolicy, PatternElement, Recognition, ResolvedArticle, SequenceItem, Target,
	TargetDefinition, TargetId,
};

const SCHEMA_DOMAIN: &[u8] = b"pulsars-hir/schema/v3";

impl Hir {
	/// Generates conventional immutable Rust HIR values and direct lowerers.
	///
	/// The emitted source expects its `include!` context to import the generated
	/// AST module as `syntax`.
	pub fn generate(&self) -> Result<String, HirGenerateError> {
		let names = GeneratedNames::new(self)?;
		let recursive_roots = recursive_category_roots(self)?;
		let schema = schema_fingerprint(self);
		let schema_bytes = schema.iter();

		let target_variants = names.target_order.iter().enumerate().map(|(index, id)| {
			let variant = &names.targets[id].type_ident;
			let index = index as u32;
			quote! { #variant = #index }
		});
		let target_name_arms = names.target_order.iter().map(|id| {
			let variant = &names.targets[id].type_ident;
			let name = &self.targets()[id.0].name;
			quote! { Self::#variant => #name }
		});
		let target_from_id_arms = names.target_order.iter().map(|id| {
			let variant = &names.targets[id].type_ident;
			let index = names
				.target_order
				.iter()
				.position(|candidate| candidate == id)
				.unwrap() as u32;
			quote! { #index => ::core::option::Option::Some(Self::#variant) }
		});

		let field_variants = names.field_order.iter().enumerate().map(|(index, key)| {
			let variant = &names.fields[key];
			let index = index as u32;
			quote! { #variant = #index }
		});
		let field_name_arms = names.field_order.iter().map(|key| {
			let variant = &names.fields[key];
			let field = &self.targets()[key.target.0].definition;
			let TargetDefinition::Product(product) = field else {
				unreachable!("field key owner must be a product");
			};
			let name = &product.fields[key.field].name;
			quote! { Self::#variant => #name }
		});
		let field_owner_arms = names.field_order.iter().map(|key| {
			let variant = &names.fields[key];
			let owner = &names.targets[&key.target].type_ident;
			quote! { Self::#variant => HirTarget::#owner }
		});
		let field_from_id_arms = names.field_order.iter().enumerate().map(|(index, key)| {
			let variant = &names.fields[key];
			let index = index as u32;
			quote! { #index => ::core::option::Option::Some(Self::#variant) }
		});
		let field_from_id = if names.field_order.is_empty() {
			quote! {
				pub const fn from_id(_id: ::pulsars_hir::HirFieldId) -> ::core::option::Option<Self> {
					::core::option::Option::None
				}
			}
		} else {
			quote! {
				pub const fn from_id(id: ::pulsars_hir::HirFieldId) -> ::core::option::Option<Self> {
					match id.get() {
						#(#field_from_id_arms,)*
						_ => ::core::option::Option::None,
					}
				}
			}
		};
		let field_repr = (!names.field_order.is_empty()).then(|| quote! { #[repr(u32)] });
		let vocabulary = generate_vocabulary(self, &names);

		let generated_types = names
			.target_order
			.iter()
			.map(|id| {
				let target = &self.targets()[id.0];
				Ok(match &target.definition {
					TargetDefinition::Syntax => generate_syntax(&names, *id, target)?,
					TargetDefinition::Unit => generate_unit(&names, *id),
					TargetDefinition::Product(product) => generate_product(&names, *id, &product.fields),
					TargetDefinition::Category(category) => {
						let variants = category.variant_targets();
						generate_category(&names, *id, &variants, recursive_roots.contains(id))
					}
				})
			})
			.collect::<Result<Vec<_>, HirGenerateError>>()?;

		let root = &names.targets[&self.root()].type_ident;
		let hir_name = self.name();
		let lowering = generate_lowering(self, &names)?;
		let tokens = quote! {
			/// Language-defined name of this generated HIR schema.
			pub const HIR_NAME: &str = #hir_name;

			/// Canonical fingerprint of the complete resolved HIR schema.
			pub const HIR_SCHEMA: ::pulsars_hir::SchemaFingerprint =
				::pulsars_hir::SchemaFingerprint::new([#(#schema_bytes),*]);

			/// Root value type generated for this HIR.
			pub type HirRoot = #root;

			/// Canonical schema-scoped identity of a generated HIR target.
			#[repr(u32)]
			#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
			pub enum HirTarget {
				#(#target_variants,)*
			}

			impl HirTarget {
				/// Decodes a schema-scoped runtime identity.
				#[must_use]
				pub const fn from_id(id: ::pulsars_hir::HirTargetId) -> ::core::option::Option<Self> {
					match id.get() {
						#(#target_from_id_arms,)*
						_ => ::core::option::Option::None,
					}
				}

				/// Erases this generated target for language-agnostic runtime artifacts.
				#[must_use]
				pub const fn id(self) -> ::pulsars_hir::HirTargetId {
					::pulsars_hir::HirTargetId::new(self as u32)
				}

				/// Returns the language-defined target name.
				#[must_use]
				pub const fn name(self) -> &'static str {
					match self {
						#(#target_name_arms,)*
					}
				}
			}

			/// Canonical schema-scoped identity of a generated product field.
			#field_repr
			#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
			pub enum HirField {
				#(#field_variants,)*
			}

			impl HirField {
				/// Decodes a schema-scoped runtime identity.
				#[must_use]
				#field_from_id

				/// Erases this generated field for language-agnostic runtime artifacts.
				#[must_use]
				pub const fn id(self) -> ::pulsars_hir::HirFieldId {
					::pulsars_hir::HirFieldId::new(self as u32)
				}

				/// Returns the field's language-defined name.
				#[must_use]
				pub const fn name(self) -> &'static str {
					match self {
						#(#field_name_arms,)*
					}
				}

				/// Returns the product target that owns this field.
				#[must_use]
				pub const fn owner(self) -> HirTarget {
					match self {
						#(#field_owner_arms,)*
					}
				}
			}

			#(#generated_types)*

			#vocabulary

			#lowering
		};

		format_source(tokens)
	}

	/// Returns the canonical fingerprint embedded by [`Hir::generate`].
	#[must_use]
	pub fn schema_fingerprint(&self) -> [u8; 32] {
		schema_fingerprint(self)
	}
}

fn article_tokens(article: ResolvedArticle) -> TokenStream {
	match article {
		ResolvedArticle::A => quote! { ::pulsars_hir::Article::A },
		ResolvedArticle::An => quote! { ::pulsars_hir::Article::An },
		ResolvedArticle::None => quote! { ::pulsars_hir::Article::None },
	}
}

fn generate_vocabulary(hir: &Hir, names: &GeneratedNames) -> TokenStream {
	let has_patterns = hir
		.targets()
		.iter()
		.any(|target| target.recognition.is_some());
	let pattern_index = if has_patterns {
		format_ident!("pattern_index")
	} else {
		format_ident!("_pattern_index")
	};
	let target_arms = names.target_order.iter().map(|id| {
		let variant = &names.targets[id].type_ident;
		let target = &hir.targets()[id.0];
		let name = &target.name;
		let article = article_tokens(target.article);
		quote! {
			HirTarget::#variant => ::pulsars_hir::Noun::new(#name, #article)
		}
	});

	let field_target_arms = names.field_order.iter().map(|key| {
		let field_variant = &names.fields[key];
		let TargetDefinition::Product(product) = &hir.targets()[key.target.0].definition else {
			unreachable!("generated field owner must be a product");
		};
		let target_id = match product.fields[key.field].value {
			FieldValue::Target { target, .. } | FieldValue::CapturedTarget { target, .. } => target,
		};
		let target_variant = &names.targets[&target_id].type_ident;
		quote! { HirField::#field_variant => HirTarget::#target_variant }
	});
	let field_target = if names.field_order.is_empty() {
		quote! {
			fn field_target(_field: ::pulsars_hir::HirFieldId) -> ::core::option::Option<::pulsars_hir::Noun> {
				::core::option::Option::None
			}
		}
	} else {
		quote! {
			fn field_target(field: ::pulsars_hir::HirFieldId) -> ::core::option::Option<::pulsars_hir::Noun> {
				let target = match HirField::from_id(field)? {
					#(#field_target_arms,)*
				};
				<Self as ::pulsars_hir::DiagnosticVocabulary>::target(target.id())
			}
		}
	};

	let pattern_arms = names.target_order.iter().filter_map(|id| {
		let recognition = hir.targets()[id.0].recognition.as_ref()?;
		let target_variant = &names.targets[id].type_ident;
		let elements = recognition
			.elements
			.iter()
			.enumerate()
			.map(|(index, element)| {
				let index = index as u32;
				let expectation = match element {
					PatternElement::Exact { spelling, .. } => {
						quote! { ::pulsars_hir::PatternExpectation::Exact(#spelling) }
					}
					PatternElement::NodeCapture {
						source_type,
						article,
						..
					} => {
						let name = source_type.name;
						let article = article_tokens(*article);
						quote! {
							::pulsars_hir::PatternExpectation::Capture(
								::pulsars_hir::Noun::new(#name, #article)
							)
						}
					}
				};
				quote! { #index => ::core::option::Option::Some(#expectation) }
			});
		let end = recognition.elements.len() as u32;
		Some(quote! {
			HirTarget::#target_variant => match #pattern_index {
				#(#elements,)*
				#end => ::core::option::Option::Some(::pulsars_hir::PatternExpectation::End),
				_ => ::core::option::Option::None,
			}
		})
	});
	let pattern_expectation = if has_patterns {
		quote! {
			fn pattern_expectation(
				target: ::pulsars_hir::HirTargetId,
				#pattern_index: u32,
			) -> ::core::option::Option<::pulsars_hir::PatternExpectation> {
				match HirTarget::from_id(target)? {
					#(#pattern_arms,)*
					_ => ::core::option::Option::None,
				}
			}
		}
	} else {
		quote! {
			fn pattern_expectation(
				_target: ::pulsars_hir::HirTargetId,
				#pattern_index: u32,
			) -> ::core::option::Option<::pulsars_hir::PatternExpectation> {
				::core::option::Option::None
			}
		}
	};

	quote! {
		/// Generated language vocabulary used by diagnostic presentation adapters.
		#[derive(Clone, Copy, Debug, Default)]
		pub struct Vocabulary;

		impl ::pulsars_hir::DiagnosticVocabulary for Vocabulary {
			fn hir_schema() -> ::pulsars_hir::SchemaFingerprint {
				HIR_SCHEMA
			}

			fn syntax_schema() -> ::pulsars_syntax::SyntaxSchemaFingerprint {
				syntax::SYNTAX_SCHEMA_FINGERPRINT
			}

			fn target(target: ::pulsars_hir::HirTargetId) -> ::core::option::Option<::pulsars_hir::Noun> {
				Some(match HirTarget::from_id(target)? {
					#(#target_arms,)*
				})
			}

			#field_target

			fn syntax_role(role: ::pulsars_syntax::SyntaxRoleId) -> ::core::option::Option<&'static str> {
				syntax::SyntaxRole::from_id(role).map(syntax::SyntaxRole::name)
			}

			#pattern_expectation
		}
	}
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct FieldKey {
	target: TargetId,
	field: usize,
}

struct TargetNames {
	type_ident: Ident,
	constructor_ident: Ident,
}

struct GeneratedNames {
	targets: HashMap<TargetId, TargetNames>,
	target_order: Vec<TargetId>,
	fields: HashMap<FieldKey, Ident>,
	field_order: Vec<FieldKey>,
}

impl GeneratedNames {
	fn new(hir: &Hir) -> Result<Self, HirGenerateError> {
		let mut target_order = (0..hir.targets().len()).map(TargetId).collect::<Vec<_>>();
		target_order
			.sort_by(|left, right| hir.targets()[left.0].name.cmp(&hir.targets()[right.0].name));

		let mut targets = HashMap::new();
		// `Vocabulary` is a public generator-owned helper emitted beside target types.
		let mut type_names = HashMap::from([(
			"Vocabulary".to_owned(),
			"generated diagnostic vocabulary".to_owned(),
		)]);
		for id in &target_order {
			let name = &hir.targets()[id.0].name;
			let rust_name = pascal_case(name);
			let Some(type_ident) = rust_ident(&rust_name) else {
				return Err(HirGenerateError::InvalidRustIdentifier { name: name.clone() });
			};
			if let Some(first) = type_names.insert(rust_name.clone(), name.clone()) {
				return Err(HirGenerateError::RustIdentifierConflict {
					first,
					second: name.clone(),
					identifier: rust_name,
				});
			}
			let constructor_name = value_identifier(name);
			let Some(constructor_ident) = rust_ident(&constructor_name) else {
				return Err(HirGenerateError::InvalidRustIdentifier { name: name.clone() });
			};
			targets.insert(
				*id,
				TargetNames {
					type_ident,
					constructor_ident,
				},
			);
		}
		for id in &target_order {
			let target = &hir.targets()[id.0];
			let TargetDefinition::Category(category) = &target.definition else {
				continue;
			};
			let mut constructors = HashMap::<String, String>::new();
			for member in category.variant_targets() {
				let member_name = &hir.targets()[member.0].name;
				let constructor = targets[&member].constructor_ident.to_string();
				if let Some(first) = constructors.insert(constructor.clone(), member_name.clone()) {
					return Err(HirGenerateError::RustIdentifierConflict {
						first: format!("{}.{}", target.name, first),
						second: format!("{}.{}", target.name, member_name),
						identifier: constructor,
					});
				}
			}
		}

		let mut field_order = Vec::new();
		for id in &target_order {
			let TargetDefinition::Product(product) = &hir.targets()[id.0].definition else {
				continue;
			};
			for field in 0..product.fields.len() {
				field_order.push(FieldKey { target: *id, field });
			}
		}
		field_order.sort_by(|left, right| {
			let left_target = &hir.targets()[left.target.0];
			let right_target = &hir.targets()[right.target.0];
			let TargetDefinition::Product(left_product) = &left_target.definition else {
				unreachable!();
			};
			let TargetDefinition::Product(right_product) = &right_target.definition else {
				unreachable!();
			};
			(
				left_target.name.as_str(),
				left_product.fields[left.field].name.as_str(),
			)
				.cmp(&(
					right_target.name.as_str(),
					right_product.fields[right.field].name.as_str(),
				))
		});

		let mut fields = HashMap::new();
		let mut field_names = HashMap::<String, (String, String)>::new();
		let mut field_methods = HashMap::<(TargetId, String), String>::new();
		for key in &field_order {
			let target = &hir.targets()[key.target.0];
			let TargetDefinition::Product(product) = &target.definition else {
				unreachable!();
			};
			let field = &product.fields[key.field];
			let qualified_name = format!("{}.{}", target.name, field.name);
			let method_name = value_identifier(&field.name);
			if rust_ident(&method_name).is_none() {
				return Err(HirGenerateError::InvalidRustIdentifier {
					name: qualified_name,
				});
			}
			if let Some(first) =
				field_methods.insert((key.target, method_name.clone()), field.name.clone())
			{
				return Err(HirGenerateError::RustIdentifierConflict {
					first: format!("{}.{}", target.name, first),
					second: qualified_name,
					identifier: method_name,
				});
			}
			let rust_name = format!("{}{}", pascal_case(&target.name), pascal_case(&field.name));
			let Some(field_ident) = rust_ident(&rust_name) else {
				return Err(HirGenerateError::InvalidRustIdentifier {
					name: qualified_name,
				});
			};
			if let Some((first_target, first_field)) =
				field_names.insert(rust_name.clone(), (target.name.clone(), field.name.clone()))
			{
				return Err(HirGenerateError::RustIdentifierConflict {
					first: format!("{first_target}.{first_field}"),
					second: format!("{}.{}", target.name, field.name),
					identifier: rust_name,
				});
			}
			fields.insert(*key, field_ident);
		}

		Ok(Self {
			targets,
			target_order,
			fields,
			field_order,
		})
	}
}

fn generate_syntax(
	names: &GeneratedNames,
	id: TargetId,
	target: &Target,
) -> Result<TokenStream, HirGenerateError> {
	let type_ident = &names.targets[&id].type_ident;
	let target_variant = type_ident;
	let input = generated_syntax_ident(
		&target.input_rust_name,
		format!("syntax input for `{}`", target.name),
	)?;

	Ok(quote! {
		#[derive(Clone, Debug)]
		pub struct #type_ident {
			syntax: ::pulsars_syntax::Syntax<
				<syntax::#input as ::pulsars_syntax::AstNode>::Language
			>,
		}

		impl #type_ident {
			/// Returns the complete immutable source subtree retained by this leaf.
			#[must_use]
			pub const fn syntax(
				&self,
			) -> &::pulsars_syntax::Syntax<
				<syntax::#input as ::pulsars_syntax::AstNode>::Language
			> {
				&self.syntax
			}

			#[must_use]
			pub fn content_id(&self) -> ::pulsars_hir::ContentId {
				<Self as ::pulsars_hir::SemanticValue>::content_id(self, HIR_SCHEMA)
			}
		}

		impl ::std::cmp::PartialEq for #type_ident {
			fn eq(&self, other: &Self) -> bool {
				::pulsars_hir::syntax_semantic_eq(&self.syntax, &other.syntax)
			}
		}

		impl ::std::cmp::Eq for #type_ident {}

		impl ::pulsars_hir::SemanticValue for #type_ident {
			fn encode_semantic(&self, encoder: &mut ::pulsars_hir::SemanticEncoder) {
				encoder.u8(3);
				encoder.u32(HirTarget::#target_variant as u32);
				::pulsars_hir::encode_syntax_semantic(&self.syntax, encoder);
			}
		}
	})
}

fn generate_unit(names: &GeneratedNames, id: TargetId) -> TokenStream {
	let type_ident = &names.targets[&id].type_ident;
	let target_variant = type_ident;

	quote! {
		#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
		pub struct #type_ident;

		impl #type_ident {
			#[must_use]
			pub const fn new() -> Self {
				Self
			}

			#[must_use]
			pub fn content_id(&self) -> ::pulsars_hir::ContentId {
				<Self as ::pulsars_hir::SemanticValue>::content_id(self, HIR_SCHEMA)
			}
		}

		impl ::pulsars_hir::SemanticValue for #type_ident {
			fn encode_semantic(&self, encoder: &mut ::pulsars_hir::SemanticEncoder) {
				encoder.u8(1);
				encoder.u32(HirTarget::#target_variant as u32);
				encoder.u64(0);
			}
		}
	}
}

fn generate_product(names: &GeneratedNames, id: TargetId, fields: &[Field]) -> TokenStream {
	let type_ident = &names.targets[&id].type_ident;
	let builder_ident = format_ident!("{type_ident}Builder");
	let complete_ident = format_ident!("Complete{type_ident}Builder");

	let field_idents = fields
		.iter()
		.map(|field| value_ident(&field.name))
		.collect::<Vec<_>>();
	let state_idents = fields
		.iter()
		.map(|field| format_ident!("{}State", pascal_case(&field.name)))
		.collect::<Vec<_>>();
	let storage_types = fields
		.iter()
		.map(|field| field_storage_type(names, field))
		.collect::<Vec<_>>();
	let base_types = fields
		.iter()
		.map(|field| field_base_type(names, field))
		.collect::<Vec<_>>();
	let default_states = fields
		.iter()
		.zip(&storage_types)
		.map(|(field, storage)| match field.cardinality {
			Cardinality::One => quote! { ::pulsars_hir::Missing },
			Cardinality::Optional | Cardinality::Many => {
				quote! { ::pulsars_hir::Defaulted<#storage> }
			}
		})
		.collect::<Vec<_>>();
	let initial_values = fields
		.iter()
		.map(|field| match field.cardinality {
			Cardinality::One => quote! { ::pulsars_hir::Missing },
			Cardinality::Optional => {
				quote! { ::pulsars_hir::Defaulted(::std::option::Option::None) }
			}
			Cardinality::Many => quote! {
				::pulsars_hir::Defaulted(
					::std::sync::Arc::from(::std::vec::Vec::new())
				)
			},
		})
		.collect::<Vec<_>>();

	let accessors =
		fields
			.iter()
			.zip(&field_idents)
			.zip(&base_types)
			.map(|((field, field_ident), base)| {
				let return_type = match field.cardinality {
					Cardinality::One => quote! { &#base },
					Cardinality::Optional => {
						quote! { ::std::option::Option<&#base> }
					}
					Cardinality::Many => quote! { &[#base] },
				};
				let body = match field.cardinality {
					Cardinality::One => quote! { &self.#field_ident },
					Cardinality::Optional => quote! { self.#field_ident.as_ref() },
					Cardinality::Many => quote! { &self.#field_ident },
				};
				quote! {
					#[must_use]
					pub fn #field_ident(&self) -> #return_type {
						#body
					}
				}
			});

	let setters = fields.iter().enumerate().map(|(index, field)| {
		generate_setter(
			&builder_ident,
			&field_idents,
			&state_idents,
			&default_states,
			&base_types,
			index,
			field,
		)
	});

	let completion_bounds = fields.iter().zip(&state_idents).zip(&storage_types).map(
		|((field, state), storage)| match field.cardinality {
			Cardinality::One => {
				quote! { #state: ::pulsars_hir::RequiredField<#storage> }
			}
			Cardinality::Optional | Cardinality::Many => {
				quote! { #state: ::pulsars_hir::DefaultableField<#storage> }
			}
		},
	);
	let completion_values = fields
		.iter()
		.zip(&field_idents)
		.zip(&state_idents)
		.zip(&storage_types)
		.map(
			|(((field, field_ident), state), storage)| match field.cardinality {
				Cardinality::One => quote! {
					#field_ident:
						<#state as ::pulsars_hir::RequiredField<#storage>>::into_required(
							self.#field_ident
						)
				},
				Cardinality::Optional | Cardinality::Many => quote! {
					#field_ident:
						<#state as ::pulsars_hir::DefaultableField<#storage>>::into_field(
							self.#field_ident
						)
				},
			},
		);

	let semantic_fields = canonical_field_indices(fields).map(|index| {
		let field = &fields[index];
		let field_ident = &field_idents[index];
		let field_variant = &names.fields[&FieldKey {
			target: id,
			field: index,
		}];
		let encode = encode_field(field, field_ident);
		quote! {
			encoder.u32(HirField::#field_variant as u32);
			#encode
		}
	});
	let target_variant = type_ident;
	let field_count = fields.len() as u64;

	quote! {
		#[derive(Clone, Debug, Eq, PartialEq)]
		pub struct #type_ident {
			#(#field_idents: #storage_types,)*
		}

		impl #type_ident {
			#[must_use]
			pub fn build<Complete>(
				configure: impl FnOnce(#builder_ident) -> Complete,
			) -> Self
			where
				Complete: #complete_ident,
			{
				configure(#builder_ident::new()).complete()
			}

			#(#accessors)*

			#[must_use]
			pub fn content_id(&self) -> ::pulsars_hir::ContentId {
				<Self as ::pulsars_hir::SemanticValue>::content_id(self, HIR_SCHEMA)
			}
		}

		#[doc(hidden)]
		pub struct #builder_ident<
			#(#state_idents = #default_states),*
		> {
			#(#field_idents: #state_idents,)*
		}

		impl #builder_ident {
			fn new() -> Self {
				Self {
					#(#field_idents: #initial_values,)*
				}
			}
		}

		#(#setters)*

		#[doc(hidden)]
		pub trait #complete_ident {
			fn complete(self) -> #type_ident;
		}

		impl<#(#state_idents),*> #complete_ident
			for #builder_ident<#(#state_idents),*>
		where
			#(#completion_bounds,)*
		{
			fn complete(self) -> #type_ident {
				#type_ident {
					#(#completion_values,)*
				}
			}
		}

		impl ::pulsars_hir::SemanticValue for #type_ident {
			fn encode_semantic(&self, encoder: &mut ::pulsars_hir::SemanticEncoder) {
				encoder.u8(1);
				encoder.u32(HirTarget::#target_variant as u32);
				encoder.u64(#field_count);
				#(#semantic_fields)*
			}
		}
	}
}

fn generate_setter(
	builder_ident: &Ident,
	field_idents: &[Ident],
	state_idents: &[Ident],
	default_states: &[TokenStream],
	base_types: &[TokenStream],
	index: usize,
	field: &Field,
) -> TokenStream {
	let method = &field_idents[index];
	let base = &base_types[index];
	let current = match field.cardinality {
		Cardinality::One => quote! { ::pulsars_hir::Missing },
		Cardinality::Optional | Cardinality::Many => default_states[index].clone(),
	};
	let impl_generics = state_idents
		.iter()
		.enumerate()
		.filter(|(candidate, _)| *candidate != index)
		.map(|(_, state)| state)
		.collect::<Vec<_>>();
	let source_states = state_idents
		.iter()
		.enumerate()
		.map(|(candidate, state)| {
			if candidate == index {
				current.clone()
			} else {
				quote! { #state }
			}
		})
		.collect::<Vec<_>>();
	let storage = match field.cardinality {
		Cardinality::One => base.clone(),
		Cardinality::Optional => quote! { ::std::option::Option<#base> },
		Cardinality::Many => quote! { ::std::sync::Arc<[#base]> },
	};
	let destination_states = state_idents
		.iter()
		.enumerate()
		.map(|(candidate, state)| {
			if candidate == index {
				quote! { ::pulsars_hir::Present<#storage> }
			} else {
				quote! { #state }
			}
		})
		.collect::<Vec<_>>();
	let assignments = field_idents.iter().enumerate().map(|(candidate, ident)| {
		if candidate == index {
			quote! { #ident: ::pulsars_hir::Present(value) }
		} else {
			quote! { #ident: self.#ident }
		}
	});

	let (method_generics, argument, where_clause, value) = match field.cardinality {
		Cardinality::One => (
			TokenStream::new(),
			quote! { value: #base },
			TokenStream::new(),
			quote! { value },
		),
		Cardinality::Optional => (
			TokenStream::new(),
			quote! { value: #base },
			TokenStream::new(),
			quote! { ::std::option::Option::Some(value) },
		),
		Cardinality::Many => (
			quote! { <Values> },
			quote! { values: Values },
			quote! { where Values: ::std::iter::IntoIterator<Item = #base> },
			quote! {
				::std::sync::Arc::from(
					values.into_iter().collect::<::std::vec::Vec<#base>>()
				)
			},
		),
	};
	let impl_header = if impl_generics.is_empty() {
		quote! { impl }
	} else {
		quote! { impl<#(#impl_generics),*> }
	};
	let prepare_value = if field.cardinality == Cardinality::One {
		TokenStream::new()
	} else {
		quote! { let value = #value; }
	};

	quote! {
		#impl_header #builder_ident<#(#source_states),*> {
			#[must_use]
			pub fn #method #method_generics(
				self,
				#argument,
			) -> #builder_ident<#(#destination_states),*>
			#where_clause
			{
				#prepare_value
				#builder_ident {
					#(#assignments,)*
				}
			}
		}
	}
}

fn generate_category(
	names: &GeneratedNames,
	id: TargetId,
	members: &[TargetId],
	recursive: bool,
) -> TokenStream {
	let type_ident = &names.targets[&id].type_ident;
	let variant_ident = format_ident!("{type_ident}Variant");
	let member_types = members
		.iter()
		.map(|member| &names.targets[member].type_ident)
		.collect::<Vec<_>>();
	let constructors = members
		.iter()
		.zip(&member_types)
		.map(|(member, member_type)| {
			let constructor = &names.targets[member].constructor_ident;
			if recursive {
				quote! {
					#[must_use]
					pub fn #constructor(value: #member_type) -> Self {
						Self(::std::sync::Arc::new(#variant_ident::#member_type(value)))
					}
				}
			} else {
				quote! {
					#[must_use]
					pub fn #constructor(value: #member_type) -> Self {
						Self::#member_type(value)
					}
				}
			}
		});
	let semantic_arms = members
		.iter()
		.zip(&member_types)
		.map(|(member, member_type)| {
			let member_target = &names.targets[member].type_ident;
			let pattern = if recursive {
				quote! { #variant_ident::#member_type(value) }
			} else {
				quote! { Self::#member_type(value) }
			};
			quote! {
				#pattern => {
					encoder.u32(HirTarget::#member_target as u32);
					::pulsars_hir::SemanticValue::encode_semantic(value, encoder);
				}
			}
		});
	let category_target = type_ident;

	if recursive {
		quote! {
			#[derive(Clone, Debug, Eq, PartialEq)]
			pub struct #type_ident(::std::sync::Arc<#variant_ident>);

			#[derive(Clone, Debug, Eq, PartialEq)]
			pub enum #variant_ident {
				#(#member_types(#member_types),)*
			}

			impl #type_ident {
				#(#constructors)*

				#[must_use]
				pub fn variant(&self) -> &#variant_ident {
					&self.0
				}

				#[must_use]
				pub fn content_id(&self) -> ::pulsars_hir::ContentId {
					<Self as ::pulsars_hir::SemanticValue>::content_id(self, HIR_SCHEMA)
				}
			}

			impl ::pulsars_hir::SemanticValue for #type_ident {
				fn encode_semantic(&self, encoder: &mut ::pulsars_hir::SemanticEncoder) {
					encoder.u8(2);
					encoder.u32(HirTarget::#category_target as u32);
					match self.variant() {
						#(#semantic_arms,)*
					}
				}
			}
		}
	} else {
		quote! {
			#[derive(Clone, Debug, Eq, PartialEq)]
			pub enum #type_ident {
				#(#member_types(#member_types),)*
			}

			impl #type_ident {
				#(#constructors)*

				#[must_use]
				pub fn content_id(&self) -> ::pulsars_hir::ContentId {
					<Self as ::pulsars_hir::SemanticValue>::content_id(self, HIR_SCHEMA)
				}
			}

			impl ::pulsars_hir::SemanticValue for #type_ident {
				fn encode_semantic(&self, encoder: &mut ::pulsars_hir::SemanticEncoder) {
					encoder.u8(2);
					encoder.u32(HirTarget::#category_target as u32);
					match self {
						#(#semantic_arms,)*
					}
				}
			}
		}
	}
}

#[derive(Clone, Copy)]
enum LoweringShape {
	Total,
	NoMatch,
	Failure,
	NoMatchOrFailure,
}

impl LoweringShape {
	fn of(hir: &Hir, id: TargetId) -> Self {
		let outcomes = hir.outcomes(id);
		match (outcomes.may_no_match, outcomes.may_fail) {
			(false, false) => Self::Total,
			(true, false) => Self::NoMatch,
			(false, true) => Self::Failure,
			(true, true) => Self::NoMatchOrFailure,
		}
	}

	fn return_type(self, value: &Ident) -> TokenStream {
		match self {
			Self::Total => quote! { ::pulsars_hir::Lowered<#value> },
			Self::NoMatch => {
				quote! { ::std::option::Option<::pulsars_hir::Lowered<#value>> }
			}
			Self::Failure => quote! {
				::std::result::Result<
					::pulsars_hir::Lowered<#value>,
					LoweringFailure
				>
			},
			Self::NoMatchOrFailure => quote! { LoweringAttempt<#value> },
		}
	}

	fn matched(self, lowered: TokenStream) -> TokenStream {
		match self {
			Self::Total => lowered,
			Self::NoMatch => quote! { ::std::option::Option::Some(#lowered) },
			Self::Failure => quote! { ::std::result::Result::Ok(#lowered) },
			Self::NoMatchOrFailure => quote! { LoweringAttempt::Matched(#lowered) },
		}
	}

	fn no_match(self) -> TokenStream {
		match self {
			Self::NoMatch => quote! { ::std::option::Option::None },
			Self::NoMatchOrFailure => quote! { LoweringAttempt::NoMatch },
			Self::Total | Self::Failure => {
				unreachable!("a statically impossible NoMatch was emitted")
			}
		}
	}

	fn failed(self, failure: TokenStream) -> TokenStream {
		match self {
			Self::Failure => quote! { ::std::result::Result::Err(#failure) },
			Self::NoMatchOrFailure => quote! { LoweringAttempt::Failed(#failure) },
			Self::Total | Self::NoMatch => {
				unreachable!("a statically impossible failure was emitted")
			}
		}
	}
}

fn generate_recognition(
	hir: &Hir,
	names: &GeneratedNames,
	id: TargetId,
) -> Result<TokenStream, HirGenerateError> {
	let target = &hir.targets()[id.0];
	let Some(recognition) = &target.recognition else {
		return Ok(TokenStream::new());
	};
	let owner = generated_syntax_ident(
		&target.input_rust_name,
		format!("syntax input for `{}`", target.name),
	)?;
	let role = generated_syntax_ident(
		&recognition.role_rust_name,
		format!("recognition role for `{}`", target.name),
	)?;
	match recognition.cardinality {
		Cardinality::One => {
			return Ok(generate_singular_token_recognition(
				hir,
				id,
				recognition,
				&owner,
				&role,
			));
		}
		Cardinality::Many => {}
		Cardinality::Optional => {
			unreachable!("optional source roles cannot author structural recognition")
		}
	}
	let owner_variant = &names.targets[&id].type_ident;
	let role_id = quote! {
		<syntax::roles::#role as ::pulsars_syntax::AstRole>::ID
	};
	let projection = quote! {
		<syntax::#owner as ::pulsars_syntax::RoleSource<
			syntax::roles::#role
		>>::role(source).collect::<::std::vec::Vec<_>>()
	};
	let shape = LoweringShape::of(hir, id);
	let mut statements = Vec::with_capacity(recognition.elements.len() + 2);
	statements.push(quote! {
		let __pulsars_sequence = #projection;
		let mut __pulsars_source_index = 0_usize;
	});

	let source_item = match &recognition.item {
		SequenceItem::Node {
			source_rust_name, ..
		} => Some(generated_syntax_ident(
			source_rust_name,
			format!("recognition item for `{}`", target.name),
		)?),
		SequenceItem::Token => None,
	};
	let mut committed = false;
	for (index, element) in recognition.elements.iter().enumerate() {
		let pattern_index =
			u32::try_from(index).expect("resolved recognition pattern index fits in u32");
		let statement = match element {
			PatternElement::Exact { spelling, .. } => {
				let missing = recognition_mismatch(
					shape,
					committed,
					owner_variant,
					&role_id,
					pattern_index,
					quote! { __pulsars_source_index },
					quote! { anchor.clone() },
				);
				let present = recognition_mismatch(
					shape,
					committed,
					owner_variant,
					&role_id,
					pattern_index,
					quote! { __pulsars_source_index },
					quote! { anchor.clone() },
				);
				let matches = match &recognition.item {
					SequenceItem::Node { .. } => quote! {
						syntax::__pulsars_matches_exact(
							&__pulsars_sequence[__pulsars_source_index],
							#spelling,
						)
					},
					SequenceItem::Token => quote! {
						__pulsars_sequence[__pulsars_source_index] == #spelling
					},
				};
				quote! {
					if __pulsars_source_index >= __pulsars_sequence.len() {
						return #missing;
					}
					if !(#matches) {
						return #present;
					}
					__pulsars_source_index += 1;
				}
			}
			PatternElement::NodeCapture {
				capture,
				source_type,
				source_rust_name,
				cardinality,
				..
			} => {
				let source = source_item
					.as_ref()
					.expect("node capture belongs to a node sequence");
				let captured = generated_syntax_ident(
					source_rust_name,
					format!("recognition capture {capture} for `{}`", target.name),
				)?;
				let local = format_ident!("__pulsars_capture_{capture}");
				let same_type = matches!(
					&recognition.item,
					SequenceItem::Node { source_type: item, .. } if item == source_type
				);
				let capture = if same_type {
					quote! {
						let __pulsars_captured =
							__pulsars_sequence[__pulsars_source_index].clone();
					}
				} else {
					let present = recognition_mismatch(
						shape,
						committed,
						owner_variant,
						&role_id,
						pattern_index,
						quote! { __pulsars_source_index },
						quote! { anchor.clone() },
					);
					quote! {
						let ::std::option::Option::Some(__pulsars_captured) =
							<syntax::#captured as ::pulsars_syntax::AstNode>::cast(
								<syntax::#source as ::pulsars_syntax::AstNode>::editor(
									&__pulsars_sequence[__pulsars_source_index],
								),
								<syntax::#source as ::pulsars_syntax::AstNode>::handle(
									&__pulsars_sequence[__pulsars_source_index],
								),
							)
						else {
							return #present;
						};
					}
				};
				match cardinality {
					Cardinality::One => {
						let missing = recognition_mismatch(
							shape,
							committed,
							owner_variant,
							&role_id,
							pattern_index,
							quote! { __pulsars_source_index },
							quote! { anchor.clone() },
						);
						quote! {
							if __pulsars_source_index >= __pulsars_sequence.len() {
								return #missing;
							}
							#capture
							let #local = (
								u32::try_from(__pulsars_source_index)
									.expect("syntax role index exceeds u32"),
								__pulsars_captured,
							);
							__pulsars_source_index += 1;
						}
					}
					Cardinality::Many => quote! {
						let mut #local = ::std::vec::Vec::new();
						while __pulsars_source_index < __pulsars_sequence.len() {
							#capture
							#local.push((
								u32::try_from(__pulsars_source_index)
									.expect("syntax role index exceeds u32"),
								__pulsars_captured,
							));
							__pulsars_source_index += 1;
						}
					},
					Cardinality::Optional => {
						unreachable!("recognition captures are never optional")
					}
				}
			}
		};
		statements.push(statement);
		committed |= element_commit(element);
	}

	if !recognition_consumes_suffix(recognition) {
		let pattern_index = u32::try_from(recognition.elements.len())
			.expect("resolved recognition pattern length fits in u32");
		let trailing = recognition_mismatch(
			shape,
			committed,
			owner_variant,
			&role_id,
			pattern_index,
			quote! { __pulsars_source_index },
			quote! { anchor.clone() },
		);
		statements.push(quote! {
			if __pulsars_source_index < __pulsars_sequence.len() {
				return #trailing;
			}
		});
	}

	Ok(quote! { #(#statements)* })
}

fn generate_singular_token_recognition(
	hir: &Hir,
	id: TargetId,
	recognition: &Recognition,
	owner: &Ident,
	role: &Ident,
) -> TokenStream {
	let spelling = match (&recognition.item, &recognition.elements[..]) {
		(
			SequenceItem::Token,
			[PatternElement::Exact {
				spelling,
				commit: false,
			}],
		) => spelling,
		_ => unreachable!("singular recognition is one uncommitted exact-token predicate"),
	};
	let no_match = LoweringShape::of(hir, id).no_match();

	quote! {
		let ::std::option::Option::Some(__pulsars_token) =
			<syntax::#owner as ::pulsars_syntax::RoleSource<
				syntax::roles::#role
			>>::role(source)
		else {
			return #no_match;
		};
		if __pulsars_token != #spelling {
			return #no_match;
		}
	}
}

fn recognition_mismatch(
	shape: LoweringShape,
	committed: bool,
	owner_variant: &Ident,
	role_id: &TokenStream,
	pattern_index: u32,
	source_index: TokenStream,
	anchor: TokenStream,
) -> TokenStream {
	if committed {
		shape.failed(quote! {
			LoweringFailure::pattern_mismatch(
				HirTarget::#owner_variant.id(),
				#anchor,
				#role_id,
				#pattern_index,
				u32::try_from(#source_index).expect("syntax role index exceeds u32"),
			)
		})
	} else {
		shape.no_match()
	}
}

fn element_commit(element: &PatternElement) -> bool {
	match element {
		PatternElement::Exact { commit, .. } | PatternElement::NodeCapture { commit, .. } => *commit,
	}
}

fn recognition_consumes_suffix(recognition: &Recognition) -> bool {
	matches!(
		recognition.elements.last(),
		Some(PatternElement::NodeCapture {
			cardinality: Cardinality::Many,
			..
		})
	)
}

fn generate_lowering(hir: &Hir, names: &GeneratedNames) -> Result<TokenStream, HirGenerateError> {
	let target_functions = names
		.target_order
		.iter()
		.map(|id| generate_target_lowerer(hir, names, *id))
		.collect::<Result<Vec<_>, _>>()?;
	let root = hir.root();
	let root_target = &hir.targets()[root.0];
	let root_input = generated_syntax_ident(
		&root_target.input_rust_name,
		format!("syntax input for `{}`", root_target.name),
	)?;
	let root_function = lowering_function_ident(root_target);

	Ok(quote! {
		#[allow(dead_code)]
		enum LoweringAttempt<T> {
			NoMatch,
			Matched(::pulsars_hir::Lowered<T>),
			Failed(LoweringFailure),
		}

		#[allow(dead_code)]
		struct LoweringFailure {
			target: ::pulsars_hir::HirTargetId,
			path: ::std::vec::Vec<::pulsars_hir::HirStep>,
			anchor: ::pulsars_syntax::SyntaxAnchor,
			kind: ::pulsars_hir::DiagnosticKind,
		}

		#[allow(dead_code)]
		impl LoweringFailure {
			fn missing_role(
				target: ::pulsars_hir::HirTargetId,
				step: ::pulsars_hir::HirStep,
				anchor: ::pulsars_syntax::SyntaxAnchor,
				role: ::pulsars_syntax::SyntaxRoleId,
			) -> Self {
				Self {
					target,
					path: ::std::vec![step],
					anchor,
					kind: ::pulsars_hir::DiagnosticKind::MissingRole { role },
				}
			}

				fn dependent_no_match(
					target: ::pulsars_hir::HirTargetId,
				path: ::std::vec::Vec<::pulsars_hir::HirStep>,
				anchor: ::pulsars_syntax::SyntaxAnchor,
				dependent: ::pulsars_hir::HirTargetId,
			) -> Self {
				Self {
					target,
					path,
					anchor,
					kind: ::pulsars_hir::DiagnosticKind::DependentNoMatch {
						target: dependent,
					},
					}
				}

				fn pattern_mismatch(
					target: ::pulsars_hir::HirTargetId,
					anchor: ::pulsars_syntax::SyntaxAnchor,
					role: ::pulsars_syntax::SyntaxRoleId,
					pattern_index: u32,
					source_index: u32,
				) -> Self {
					Self {
						target,
						path: ::std::vec::Vec::new(),
						anchor,
						kind: ::pulsars_hir::DiagnosticKind::PatternMismatch {
							role,
							pattern_index,
							source_index,
						},
					}
				}

				fn stale_syntax(
					target: ::pulsars_hir::HirTargetId,
					anchor: ::pulsars_syntax::SyntaxAnchor,
				) -> Self {
					Self {
						target,
						path: ::std::vec::Vec::new(),
						anchor,
						kind: ::pulsars_hir::DiagnosticKind::StaleSyntax,
					}
				}

				fn prefix(mut self, step: ::pulsars_hir::HirStep) -> Self {
				self.path.insert(0, step);
				self
			}

			fn into_diagnostic(self) -> ::pulsars_hir::Diagnostic {
				::pulsars_hir::Diagnostic::new(
					self.target,
					self.path,
					self.anchor,
					self.kind,
				)
			}
		}

		#(#target_functions)*

		/// Lowers one generated syntax root into semantic HIR, provenance, and
		/// recovered structural diagnostics.
		#[must_use]
		pub fn lower(
			source: &syntax::#root_input,
		) -> (
			::pulsars_hir::Lowered<HirRoot>,
			::pulsars_hir::Diagnostics,
		) {
			let anchor = ::pulsars_syntax::SyntaxAnchor::root();
			let origin = ::pulsars_hir::Origin::direct(anchor.clone());
			let mut diagnostics = ::std::vec::Vec::new();
			let lowered = #root_function(
				source,
				anchor,
				origin,
				&mut diagnostics,
			);
			let diagnostics = ::pulsars_hir::Diagnostics::from_entries(
				HIR_SCHEMA,
				syntax::SYNTAX_SCHEMA_FINGERPRINT,
				diagnostics,
			);
			(lowered, diagnostics)
		}
	})
}

fn generate_target_lowerer(
	hir: &Hir,
	names: &GeneratedNames,
	id: TargetId,
) -> Result<TokenStream, HirGenerateError> {
	match &hir.targets()[id.0].definition {
		TargetDefinition::Syntax => generate_syntax_lowerer(hir, names, id),
		TargetDefinition::Unit => generate_unit_lowerer(hir, names, id),
		TargetDefinition::Product(product) => generate_product_lowerer(hir, names, id, &product.fields),
		TargetDefinition::Category(category) => generate_category_lowerer(hir, names, id, category),
	}
}

fn generate_syntax_lowerer(
	hir: &Hir,
	names: &GeneratedNames,
	id: TargetId,
) -> Result<TokenStream, HirGenerateError> {
	let target = &hir.targets()[id.0];
	let input = generated_syntax_ident(
		&target.input_rust_name,
		format!("syntax input for `{}`", target.name),
	)?;
	let output = &names.targets[&id].type_ident;
	let target_variant = output;
	let function = lowering_function_ident(target);
	let shape = LoweringShape::of(hir, id);
	let return_type = shape.return_type(output);
	let stale = shape.failed(quote! {
		LoweringFailure::stale_syntax(
			HirTarget::#target_variant.id(),
			anchor.clone(),
		)
	});
	let recognition = generate_recognition(hir, names, id)?;
	let matched = shape.matched(quote! {
		::pulsars_hir::Lowered::new(#output { syntax }, origins)
	});

	Ok(quote! {
		fn #function(
			source: &syntax::#input,
			anchor: ::pulsars_syntax::SyntaxAnchor,
			origin: ::pulsars_hir::Origin,
			diagnostics: &mut ::std::vec::Vec<::pulsars_hir::Diagnostic>,
		) -> #return_type {
			let ::std::option::Option::Some(syntax) =
				<syntax::#input as ::pulsars_syntax::AstNode>::syntax(source)
			else {
				return #stale;
			};
			#recognition
			let origins = ::pulsars_hir::Origins::new(
				HIR_SCHEMA,
				syntax::SYNTAX_SCHEMA_FINGERPRINT,
				origin,
			)
			.expect("generated lowering root origin is schema compatible");
			let _ = diagnostics;
			#matched
		}
	})
}

fn generate_unit_lowerer(
	hir: &Hir,
	names: &GeneratedNames,
	id: TargetId,
) -> Result<TokenStream, HirGenerateError> {
	let target = &hir.targets()[id.0];
	let input = generated_syntax_ident(
		&target.input_rust_name,
		format!("syntax input for `{}`", target.name),
	)?;
	let output = &names.targets[&id].type_ident;
	let function = lowering_function_ident(target);
	let shape = LoweringShape::of(hir, id);
	let return_type = shape.return_type(output);
	let recognition = generate_recognition(hir, names, id)?;
	let matched = shape.matched(quote! {
		::pulsars_hir::Lowered::new(#output::new(), origins)
	});

	Ok(quote! {
		fn #function(
			source: &syntax::#input,
			anchor: ::pulsars_syntax::SyntaxAnchor,
			origin: ::pulsars_hir::Origin,
			diagnostics: &mut ::std::vec::Vec<::pulsars_hir::Diagnostic>,
		) -> #return_type {
			#recognition
			let origins = ::pulsars_hir::Origins::new(
				HIR_SCHEMA,
				syntax::SYNTAX_SCHEMA_FINGERPRINT,
				origin,
			)
			.expect("generated lowering root origin is schema compatible");
			let _ = (source, anchor, diagnostics);
			#matched
		}
	})
}

fn generate_product_lowerer(
	hir: &Hir,
	names: &GeneratedNames,
	id: TargetId,
	fields: &[Field],
) -> Result<TokenStream, HirGenerateError> {
	let target = &hir.targets()[id.0];
	let input = generated_syntax_ident(
		&target.input_rust_name,
		format!("syntax input for `{}`", target.name),
	)?;
	let output = &names.targets[&id].type_ident;
	let function = lowering_function_ident(target);
	let shape = LoweringShape::of(hir, id);
	let return_type = shape.return_type(output);
	let recognition = generate_recognition(hir, names, id)?;
	let mut statements = Vec::with_capacity(fields.len());
	let mut initializers = Vec::with_capacity(fields.len());
	for (index, field) in fields.iter().enumerate() {
		statements.push(generate_product_field(hir, names, id, index, field, shape)?);
		let field_ident = value_ident(&field.name);
		let local = format_ident!("__pulsars_field_{index}");
		initializers.push(quote! { #field_ident: #local });
	}
	let matched = shape.matched(quote! {
		::pulsars_hir::Lowered::new(value, origins)
	});

	Ok(quote! {
		fn #function(
			source: &syntax::#input,
			anchor: ::pulsars_syntax::SyntaxAnchor,
			origin: ::pulsars_hir::Origin,
			diagnostics: &mut ::std::vec::Vec<::pulsars_hir::Diagnostic>,
		) -> #return_type {
			#recognition
			let mut children = ::std::vec::Vec::new();
			#(#statements)*
			let value = #output {
				#(#initializers,)*
			};
			let origins = ::pulsars_hir::Origins::branch(
				HIR_SCHEMA,
				syntax::SYNTAX_SCHEMA_FINGERPRINT,
				origin,
				children,
			)
			.expect("generated lowering origin paths are unique and schema compatible");
			let _ = diagnostics;
			#matched
		}
	})
}

fn generate_product_field(
	hir: &Hir,
	names: &GeneratedNames,
	owner: TargetId,
	index: usize,
	field: &Field,
	owner_shape: LoweringShape,
) -> Result<TokenStream, HirGenerateError> {
	if matches!(field.value, FieldValue::CapturedTarget { .. }) {
		return generate_captured_product_field(hir, names, owner, index, field, owner_shape);
	}

	let owner_target = &hir.targets()[owner.0];
	let owner_input = generated_syntax_ident(
		&owner_target.input_rust_name,
		format!("syntax input for `{}`", owner_target.name),
	)?;
	let role_rust_name = match &field.value {
		FieldValue::Target { role_rust_name, .. } => role_rust_name,
		FieldValue::CapturedTarget { .. } => {
			unreachable!("captured fields were handled before role projection")
		}
	};
	let role = generated_syntax_ident(
		role_rust_name,
		format!("syntax role for `{}.{}`", owner_target.name, field.name),
	)?;
	let field_variant = &names.fields[&FieldKey {
		target: owner,
		field: index,
	}];
	let owner_variant = &names.targets[&owner].type_ident;
	let local = format_ident!("__pulsars_field_{index}");
	let selection = format_ident!("__pulsars_selection_{index}");
	let selected = format_ident!("__pulsars_selected_{index}");
	let child_anchor = format_ident!("__pulsars_anchor_{index}");
	let lowered = format_ident!("__pulsars_lowered_{index}");
	let step = quote! {
		::pulsars_hir::HirStep::new(HirField::#field_variant.id(), __pulsars_index)
	};
	let projection = quote! {
		<syntax::#owner_input as ::pulsars_syntax::RoleSource<
			syntax::roles::#role
		>>::role(source)
	};
	let role_id = quote! {
		<syntax::roles::#role as ::pulsars_syntax::AstRole>::ID
	};
	let missing = if field.cardinality == Cardinality::One {
		owner_shape.failed(quote! {
			LoweringFailure::missing_role(
				HirTarget::#owner_variant.id(),
				::pulsars_hir::HirStep::new(HirField::#field_variant.id(), 0),
				anchor.clone(),
				#role_id,
			)
		})
	} else {
		TokenStream::new()
	};

	match &field.value {
		FieldValue::Target {
			target: dependency, ..
		} => {
			let dependency_target = &hir.targets()[dependency.0];
			let dependency_function = lowering_function_ident(dependency_target);
			let dependency_variant = &names.targets[dependency].type_ident;
			let dependency_shape = LoweringShape::of(hir, *dependency);
			let dependency_outcomes = hir.outcomes(*dependency);
			let call = quote! {
				#dependency_function(
					&#selected,
					#child_anchor.clone(),
					::pulsars_hir::Origin::direct(#child_anchor.clone()),
					diagnostics,
				)
			};
			let no_match_failure = if dependency_outcomes.may_no_match {
				owner_shape.failed(quote! {
					LoweringFailure::dependent_no_match(
						HirTarget::#owner_variant.id(),
						::std::vec![#step],
						#child_anchor.clone(),
						HirTarget::#dependency_variant.id(),
					)
				})
			} else {
				TokenStream::new()
			};
			let propagated = if dependency_outcomes.may_fail {
				owner_shape.failed(quote! {
					__pulsars_failure.prefix(#step)
				})
			} else {
				TokenStream::new()
			};
			let normalize = normalize_dependent_call(
				dependency_shape,
				call,
				&lowered,
				no_match_failure,
				propagated,
			);
			let selected_body = quote! {
				let #child_anchor = anchor.child(#role_id, __pulsars_index);
				#normalize
				let (__pulsars_value, __pulsars_origins) = #lowered.into_parts();
				children.push((#step, __pulsars_origins));
				__pulsars_value
			};
			Ok(match field.cardinality {
				Cardinality::One => quote! {
					let #selection = #projection;
					let ::std::option::Option::Some(#selected) = #selection else {
						return #missing;
					};
					let __pulsars_index = 0;
					let #local = { #selected_body };
				},
				Cardinality::Optional => quote! {
					let #selection = #projection;
					let #local = match #selection {
						::std::option::Option::Some(#selected) => {
							let __pulsars_index = 0;
							::std::option::Option::Some({ #selected_body })
						}
						::std::option::Option::None => ::std::option::Option::None,
					};
				},
				Cardinality::Many => quote! {
					let #selection = #projection;
					let mut __pulsars_values = ::std::vec::Vec::new();
					for (__pulsars_index, #selected) in
						(0_u32..).zip(#selection)
					{
						__pulsars_values.push({ #selected_body });
					}
					let #local = ::std::sync::Arc::from(__pulsars_values);
				},
			})
		}
		FieldValue::CapturedTarget { .. } => {
			unreachable!("captured fields are generated before role projection")
		}
	}
}

fn generate_captured_product_field(
	hir: &Hir,
	names: &GeneratedNames,
	owner: TargetId,
	index: usize,
	field: &Field,
	owner_shape: LoweringShape,
) -> Result<TokenStream, HirGenerateError> {
	let owner_target = &hir.targets()[owner.0];
	let recognition = owner_target
		.recognition
		.as_ref()
		.expect("resolved captured field has structural recognition");
	let role = generated_syntax_ident(
		&recognition.role_rust_name,
		format!("recognition role for `{}`", owner_target.name),
	)?;
	let role_id = quote! {
		<syntax::roles::#role as ::pulsars_syntax::AstRole>::ID
	};
	let field_variant = &names.fields[&FieldKey {
		target: owner,
		field: index,
	}];
	let owner_variant = &names.targets[&owner].type_ident;
	let local = format_ident!("__pulsars_field_{index}");
	let child_anchor = format_ident!("__pulsars_anchor_{index}");
	let lowered = format_ident!("__pulsars_lowered_{index}");
	let step = quote! {
		::pulsars_hir::HirStep::new(HirField::#field_variant.id(), __pulsars_index)
	};

	match &field.value {
		FieldValue::CapturedTarget {
			capture,
			target: dependency,
		} => {
			let capture = format_ident!("__pulsars_capture_{capture}");
			let dependency_target = &hir.targets()[dependency.0];
			let dependency_function = lowering_function_ident(dependency_target);
			let dependency_variant = &names.targets[dependency].type_ident;
			let dependency_shape = LoweringShape::of(hir, *dependency);
			let dependency_outcomes = hir.outcomes(*dependency);
			let call = quote! {
				#dependency_function(
					&__pulsars_selected,
					#child_anchor.clone(),
					::pulsars_hir::Origin::direct(#child_anchor.clone()),
					diagnostics,
				)
			};
			let no_match_failure = if dependency_outcomes.may_no_match {
				owner_shape.failed(quote! {
					LoweringFailure::dependent_no_match(
						HirTarget::#owner_variant.id(),
						::std::vec![#step],
						#child_anchor.clone(),
						HirTarget::#dependency_variant.id(),
					)
				})
			} else {
				TokenStream::new()
			};
			let propagated = if dependency_outcomes.may_fail {
				owner_shape.failed(quote! {
					__pulsars_failure.prefix(#step)
				})
			} else {
				TokenStream::new()
			};
			let normalize = normalize_dependent_call(
				dependency_shape,
				call,
				&lowered,
				no_match_failure,
				propagated,
			);
			let selected_body = quote! {
				let #child_anchor = anchor.child(#role_id, __pulsars_syntax_index);
				#normalize
				let (__pulsars_value, __pulsars_origins) = #lowered.into_parts();
				children.push((#step, __pulsars_origins));
				__pulsars_value
			};
			Ok(match field.cardinality {
				Cardinality::One => quote! {
					let (__pulsars_syntax_index, __pulsars_selected) = #capture;
					let __pulsars_index = 0;
					let #local = { #selected_body };
				},
				Cardinality::Many => quote! {
					let mut __pulsars_values = ::std::vec::Vec::new();
					for (__pulsars_index, (__pulsars_syntax_index, __pulsars_selected)) in
						(0_u32..).zip(#capture)
					{
						__pulsars_values.push({ #selected_body });
					}
					let #local = ::std::sync::Arc::from(__pulsars_values);
				},
				Cardinality::Optional => {
					unreachable!("recognition captures are never optional")
				}
			})
		}
		FieldValue::Target { .. } => {
			unreachable!("role fields are generated by the role projection path")
		}
	}
}

fn normalize_dependent_call(
	shape: LoweringShape,
	call: TokenStream,
	lowered: &Ident,
	no_match: TokenStream,
	failed: TokenStream,
) -> TokenStream {
	match shape {
		LoweringShape::Total => quote! {
			let #lowered = #call;
		},
		LoweringShape::NoMatch => quote! {
			let ::std::option::Option::Some(#lowered) = #call else {
				return #no_match;
			};
		},
		LoweringShape::Failure => quote! {
			let #lowered = match #call {
				::std::result::Result::Ok(lowered) => lowered,
				::std::result::Result::Err(__pulsars_failure) => return #failed,
			};
		},
		LoweringShape::NoMatchOrFailure => quote! {
			let #lowered = match #call {
				LoweringAttempt::Matched(lowered) => lowered,
				LoweringAttempt::NoMatch => return #no_match,
				LoweringAttempt::Failed(__pulsars_failure) => return #failed,
			};
		},
	}
}

fn generate_category_lowerer(
	hir: &Hir,
	names: &GeneratedNames,
	id: TargetId,
	category: &CategoryDefinition,
) -> Result<TokenStream, HirGenerateError> {
	let target = &hir.targets()[id.0];
	let input = generated_syntax_ident(
		&target.input_rust_name,
		format!("syntax input for `{}`", target.name),
	)?;
	let output = &names.targets[&id].type_ident;
	let function = lowering_function_ident(target);
	let shape = LoweringShape::of(hir, id);
	let return_type = shape.return_type(output);
	let recognition = generate_recognition(hir, names, id)?;
	let terminal = category.members.iter().position(|member| {
		hir.targets()[member.0].input_type == target.input_type && !hir.outcomes(*member).may_no_match
	});
	let ordinary_end = terminal.map_or(category.members.len(), |index| index);
	let ordinary = category.members[..ordinary_end]
		.iter()
		.enumerate()
		.map(|(index, member)| {
			generate_category_member_statement(hir, names, id, *member, index, category)
		})
		.collect::<Result<Vec<_>, _>>()?;
	let tail = match terminal {
		Some(index) => {
			generate_category_terminal_member(hir, names, id, category.members[index], index, category)?
		}
		None => generate_category_no_match(hir, names, id, category)?,
	};

	Ok(quote! {
		fn #function(
			source: &syntax::#input,
			anchor: ::pulsars_syntax::SyntaxAnchor,
			origin: ::pulsars_hir::Origin,
			diagnostics: &mut ::std::vec::Vec<::pulsars_hir::Diagnostic>,
		) -> #return_type {
			#recognition
			#(#ordinary)*
			#tail
		}
	})
}

fn generate_category_member_statement(
	hir: &Hir,
	names: &GeneratedNames,
	category_id: TargetId,
	member: TargetId,
	index: usize,
	category: &CategoryDefinition,
) -> Result<TokenStream, HirGenerateError> {
	let category_target = &hir.targets()[category_id.0];
	let member_target = &hir.targets()[member.0];
	let member_input = generated_syntax_ident(
		&member_target.input_rust_name,
		format!("syntax input for `{}`", member_target.name),
	)?;
	let member_function = lowering_function_ident(member_target);
	let candidate = format_ident!("__pulsars_candidate_{index}");
	let call = quote! {
		#member_function(
			&#candidate,
			anchor.clone(),
			origin.clone(),
			diagnostics,
		)
	};
	let matched = category_matched(hir, names, category_id, member, quote! { lowered });
	let failure = if hir.outcomes(member).may_fail {
		category_failure(hir, names, category_id, category, quote! { failure })?
	} else {
		TokenStream::new()
	};
	let attempt = match LoweringShape::of(hir, member) {
		LoweringShape::Total => quote! {
			let lowered = #call;
			return #matched;
		},
		LoweringShape::NoMatch => quote! {
			if let ::std::option::Option::Some(lowered) = #call {
				return #matched;
			}
		},
		LoweringShape::Failure => quote! {
			match #call {
				::std::result::Result::Ok(lowered) => return #matched,
				::std::result::Result::Err(failure) => return #failure,
			}
		},
		LoweringShape::NoMatchOrFailure => quote! {
			match #call {
				LoweringAttempt::Matched(lowered) => return #matched,
				LoweringAttempt::NoMatch => {}
				LoweringAttempt::Failed(failure) => return #failure,
			}
		},
	};

	if member_target.input_type == category_target.input_type {
		Ok(quote! {
			let #candidate = source.clone();
			#attempt
		})
	} else {
		let category_input = generated_syntax_ident(
			&category_target.input_rust_name,
			format!("syntax input for `{}`", category_target.name),
		)?;
		Ok(quote! {
			if let ::std::option::Option::Some(#candidate) =
				<syntax::#member_input as ::pulsars_syntax::AstNode>::cast(
					<syntax::#category_input as ::pulsars_syntax::AstNode>::editor(source),
					<syntax::#category_input as ::pulsars_syntax::AstNode>::handle(source),
				)
			{
				#attempt
			}
		})
	}
}

fn generate_category_terminal_member(
	hir: &Hir,
	names: &GeneratedNames,
	category_id: TargetId,
	member: TargetId,
	index: usize,
	category: &CategoryDefinition,
) -> Result<TokenStream, HirGenerateError> {
	let category_target = &hir.targets()[category_id.0];
	let member_target = &hir.targets()[member.0];
	debug_assert_eq!(member_target.input_type, category_target.input_type);
	debug_assert!(!hir.outcomes(member).may_no_match);
	let member_function = lowering_function_ident(member_target);
	let candidate = format_ident!("__pulsars_candidate_{index}");
	let call = quote! {
		#member_function(
			&#candidate,
			anchor.clone(),
			origin,
			diagnostics,
		)
	};
	let matched = category_matched(hir, names, category_id, member, quote! { lowered });
	let failure = if hir.outcomes(member).may_fail {
		category_failure(hir, names, category_id, category, quote! { failure })?
	} else {
		TokenStream::new()
	};
	let tail = match LoweringShape::of(hir, member) {
		LoweringShape::Total => quote! {
			let lowered = #call;
			#matched
		},
		LoweringShape::Failure => quote! {
			match #call {
				::std::result::Result::Ok(lowered) => #matched,
				::std::result::Result::Err(failure) => #failure,
			}
		},
		LoweringShape::NoMatch | LoweringShape::NoMatchOrFailure => {
			unreachable!("terminal category member cannot return NoMatch")
		}
	};

	Ok(quote! {
		let #candidate = source.clone();
		#tail
	})
}

fn generate_category_no_match(
	hir: &Hir,
	names: &GeneratedNames,
	id: TargetId,
	category: &CategoryDefinition,
) -> Result<TokenStream, HirGenerateError> {
	let shape = LoweringShape::of(hir, id);
	match category.no_match {
		NoMatchPolicy::Propagate => Ok(shape.no_match()),
		NoMatchPolicy::Otherwise(fallback) => {
			let fallback_target = &hir.targets()[fallback.0];
			let fallback_function = lowering_function_ident(fallback_target);
			let call = quote! {{
				let fallback_origin = ::pulsars_hir::Origin::synthetic(
					[anchor.clone()],
					::pulsars_hir::SyntheticReason::Generated,
				)
				.expect("generated fallback has its input anchor");
				#fallback_function(
					source,
					anchor.clone(),
					fallback_origin,
					diagnostics,
				)
			}};
			let fallback_outcomes = hir.outcomes(fallback);
			let no_match = if fallback_outcomes.may_no_match {
				shape.no_match()
			} else {
				TokenStream::new()
			};
			let failure = if fallback_outcomes.may_fail {
				category_failure(hir, names, id, category, quote! { failure })?
			} else {
				TokenStream::new()
			};
			Ok(map_category_call(
				hir, names, id, fallback, call, no_match, failure,
			))
		}
		NoMatchPolicy::Unspecified => {
			unreachable!("a reachable category NoMatch requires a policy")
		}
	}
}

fn map_category_call(
	hir: &Hir,
	names: &GeneratedNames,
	category: TargetId,
	member: TargetId,
	call: TokenStream,
	no_match: TokenStream,
	failure: TokenStream,
) -> TokenStream {
	let matched = category_matched(hir, names, category, member, quote! { lowered });
	match LoweringShape::of(hir, member) {
		LoweringShape::Total => quote! {{
			let lowered = #call;
			#matched
		}},
		LoweringShape::NoMatch => quote! {
			match #call {
				::std::option::Option::Some(lowered) => #matched,
				::std::option::Option::None => #no_match,
			}
		},
		LoweringShape::Failure => quote! {
			match #call {
				::std::result::Result::Ok(lowered) => #matched,
				::std::result::Result::Err(failure) => #failure,
			}
		},
		LoweringShape::NoMatchOrFailure => quote! {
			match #call {
				LoweringAttempt::Matched(lowered) => #matched,
				LoweringAttempt::NoMatch => #no_match,
				LoweringAttempt::Failed(failure) => #failure,
			}
		},
	}
}

fn category_matched(
	hir: &Hir,
	names: &GeneratedNames,
	category: TargetId,
	member: TargetId,
	lowered: TokenStream,
) -> TokenStream {
	let output = &names.targets[&category].type_ident;
	let constructor = &names.targets[&member].constructor_ident;
	let shape = LoweringShape::of(hir, category);
	let matched = shape.matched(quote! {
		::pulsars_hir::Lowered::new(
			#output::#constructor(value),
			origins,
		)
	});
	quote! {{
		let (value, origins) = #lowered.into_parts();
		#matched
	}}
}

fn category_failure(
	hir: &Hir,
	names: &GeneratedNames,
	id: TargetId,
	category: &CategoryDefinition,
	failure: TokenStream,
) -> Result<TokenStream, HirGenerateError> {
	let shape = LoweringShape::of(hir, id);
	match category.failure {
		FailurePolicy::Propagate => Ok(shape.failed(failure)),
		FailurePolicy::RecoverWith(recovery) => {
			let current_variant = &names.targets[&id].type_ident;
			let recovery_variant = &names.targets[&recovery].type_ident;
			let recovery_target = &hir.targets()[recovery.0];
			let recovery_function = lowering_function_ident(recovery_target);
			let recovery_call = quote! {
				#recovery_function(
					source,
					anchor.clone(),
					recovery_origin,
					diagnostics,
				)
			};
			let recovery_outcomes = hir.outcomes(recovery);
			let recovery_no_match = if recovery_outcomes.may_no_match {
				shape.failed(quote! {
					LoweringFailure::dependent_no_match(
						HirTarget::#current_variant.id(),
						::std::vec::Vec::new(),
						anchor.clone(),
						HirTarget::#recovery_variant.id(),
					)
				})
			} else {
				TokenStream::new()
			};
			let recovery_failure = if recovery_outcomes.may_fail {
				shape.failed(quote! { failure })
			} else {
				TokenStream::new()
			};
			let mapped = map_category_call(
				hir,
				names,
				id,
				recovery,
				recovery_call,
				recovery_no_match,
				recovery_failure,
			);
			Ok(quote! {{
				let recovered_failure = #failure;
				diagnostics.push(recovered_failure.into_diagnostic());
				let recovery_origin = ::pulsars_hir::Origin::synthetic(
					[anchor.clone()],
					::pulsars_hir::SyntheticReason::Recovered,
				)
				.expect("generated recovery has its failed input anchor");
				#mapped
			}})
		}
		FailurePolicy::Unspecified => {
			unreachable!("a reachable category failure requires a policy")
		}
	}
}

fn lowering_function_ident(target: &Target) -> Ident {
	format_ident!("__pulsars_lower_{}", value_identifier(&target.name))
}

fn generated_syntax_ident(value: &str, context: String) -> Result<Ident, HirGenerateError> {
	rust_ident(value).ok_or(HirGenerateError::InvalidRustIdentifier {
		name: format!("{context}: {value}"),
	})
}

fn field_base_type(names: &GeneratedNames, field: &Field) -> TokenStream {
	match &field.value {
		FieldValue::Target { target, .. } | FieldValue::CapturedTarget { target, .. } => {
			let target = &names.targets[target].type_ident;
			quote! { #target }
		}
	}
}

fn field_storage_type(names: &GeneratedNames, field: &Field) -> TokenStream {
	let base = field_base_type(names, field);
	match field.cardinality {
		Cardinality::One => base,
		Cardinality::Optional => quote! { ::std::option::Option<#base> },
		Cardinality::Many => quote! { ::std::sync::Arc<[#base]> },
	}
}

fn encode_field(field: &Field, field_ident: &Ident) -> TokenStream {
	match field.cardinality {
		Cardinality::One => quote! {
			encoder.u8(1);
			::pulsars_hir::SemanticValue::encode_semantic(&self.#field_ident, encoder);
		},
		Cardinality::Optional => quote! {
			match &self.#field_ident {
				::std::option::Option::Some(value) => {
					encoder.u8(1);
					::pulsars_hir::SemanticValue::encode_semantic(value, encoder);
				}
				::std::option::Option::None => encoder.u8(0),
			}
		},
		Cardinality::Many => quote! {
			encoder.u64(self.#field_ident.len() as u64);
			for value in self.#field_ident.iter() {
				::pulsars_hir::SemanticValue::encode_semantic(value, encoder);
			}
		},
	}
}

fn canonical_field_indices(fields: &[Field]) -> impl Iterator<Item = usize> {
	let mut indices = (0..fields.len()).collect::<Vec<_>>();
	indices.sort_by(|left, right| fields[*left].name.cmp(&fields[*right].name));
	indices.into_iter()
}

fn recursive_category_roots(hir: &Hir) -> Result<HashSet<TargetId>, HirGenerateError> {
	let edges = hir
		.targets()
		.iter()
		.map(|target| match &target.definition {
			TargetDefinition::Syntax | TargetDefinition::Unit => Vec::new(),
			TargetDefinition::Product(product) => product
				.fields
				.iter()
				.map(|field| match field.value {
					FieldValue::Target { target, .. } | FieldValue::CapturedTarget { target, .. } => target,
				})
				.collect::<Vec<_>>(),
			TargetDefinition::Category(category) => category.variant_targets(),
		})
		.collect::<Vec<_>>();
	let components = strongly_connected_components(&edges);
	let mut roots = HashSet::new();

	for component in components {
		let recursive =
			component.len() > 1 || component.first().is_some_and(|id| edges[id.0].contains(id));
		if !recursive {
			continue;
		}

		let categories = component
			.iter()
			.filter(|id| {
				matches!(
					hir.targets()[id.0].definition,
					TargetDefinition::Category(_)
				)
			})
			.copied()
			.collect::<Vec<_>>();
		if categories.is_empty() {
			return Err(HirGenerateError::UnsupportedRecursiveFamily {
				targets: component
					.iter()
					.map(|id| hir.targets()[id.0].name.clone())
					.collect(),
				category_roots: categories
					.iter()
					.map(|id| hir.targets()[id.0].name.clone())
					.collect(),
			});
		}
		roots.extend(categories);
	}

	Ok(roots)
}

fn strongly_connected_components(edges: &[Vec<TargetId>]) -> Vec<Vec<TargetId>> {
	struct Tarjan<'a> {
		edges: &'a [Vec<TargetId>],
		next_index: usize,
		indices: Vec<Option<usize>>,
		lowlinks: Vec<usize>,
		stack: Vec<TargetId>,
		on_stack: Vec<bool>,
		components: Vec<Vec<TargetId>>,
	}

	impl Tarjan<'_> {
		fn visit(&mut self, node: TargetId) {
			let index = self.next_index;
			self.next_index += 1;
			self.indices[node.0] = Some(index);
			self.lowlinks[node.0] = index;
			self.stack.push(node);
			self.on_stack[node.0] = true;

			for &child in &self.edges[node.0] {
				if self.indices[child.0].is_none() {
					self.visit(child);
					self.lowlinks[node.0] = self.lowlinks[node.0].min(self.lowlinks[child.0]);
				} else if self.on_stack[child.0] {
					self.lowlinks[node.0] =
						self.lowlinks[node.0].min(self.indices[child.0].expect("visited child index"));
				}
			}

			if self.lowlinks[node.0] == index {
				let mut component = Vec::new();
				loop {
					let member = self.stack.pop().expect("component stack");
					self.on_stack[member.0] = false;
					component.push(member);
					if member == node {
						break;
					}
				}
				component.sort_by_key(|id| id.0);
				self.components.push(component);
			}
		}
	}

	let mut tarjan = Tarjan {
		edges,
		next_index: 0,
		indices: vec![None; edges.len()],
		lowlinks: vec![0; edges.len()],
		stack: Vec::new(),
		on_stack: vec![false; edges.len()],
		components: Vec::new(),
	};
	for index in 0..edges.len() {
		if tarjan.indices[index].is_none() {
			tarjan.visit(TargetId(index));
		}
	}
	tarjan.components
}

fn schema_fingerprint(hir: &Hir) -> [u8; 32] {
	struct Encoder(Sha256);

	impl Encoder {
		fn bytes(&mut self, value: &[u8]) {
			self.0.update((value.len() as u64).to_le_bytes());
			self.0.update(value);
		}

		fn text(&mut self, value: &str) {
			self.bytes(value.as_bytes());
		}

		fn u8(&mut self, value: u8) {
			self.0.update([value]);
		}

		fn u64(&mut self, value: u64) {
			self.0.update(value.to_le_bytes());
		}
	}

	let mut encoder = Encoder(Sha256::new());
	encoder.bytes(SCHEMA_DOMAIN);
	encoder.text(hir.name());
	encoder.text(&hir.targets()[hir.root().0].name);

	let mut target_order = hir.targets().iter().collect::<Vec<_>>();
	target_order.sort_by(|left, right| left.name.cmp(&right.name));
	encoder.u64(target_order.len() as u64);
	for target in target_order {
		encoder.text(&target.name);
		encoder.text(target.input_type.language);
		encoder.text(target.input_type.name);
		match &target.recognition {
			None => encoder.u8(0),
			Some(recognition) => {
				encoder.u8(1);
				encoder.text(&recognition.role);
				encoder.u8(match recognition.cardinality {
					Cardinality::One => 1,
					Cardinality::Optional => 2,
					Cardinality::Many => 3,
				});
				match recognition.item {
					SequenceItem::Node { source_type, .. } => {
						encoder.u8(1);
						encoder.text(source_type.language);
						encoder.text(source_type.name);
					}
					SequenceItem::Token => encoder.u8(2),
				}
				encoder.u64(recognition.elements.len() as u64);
				for element in &recognition.elements {
					match element {
						PatternElement::Exact { spelling, commit } => {
							encoder.u8(1);
							encoder.text(spelling);
							encoder.u8(u8::from(*commit));
						}
						PatternElement::NodeCapture {
							capture,
							source_type,
							cardinality,
							commit,
							..
						} => {
							encoder.u8(2);
							encoder.u64(u64::from(*capture));
							encoder.text(source_type.language);
							encoder.text(source_type.name);
							encoder.u8(match cardinality {
								Cardinality::One => 1,
								Cardinality::Optional => 2,
								Cardinality::Many => 3,
							});
							encoder.u8(u8::from(*commit));
						}
					}
				}
			}
		}
		match &target.definition {
			TargetDefinition::Syntax => {
				encoder.u8(4);
			}
			TargetDefinition::Unit => {
				encoder.u8(3);
			}
			TargetDefinition::Product(product) => {
				encoder.u8(1);
				encoder.u8(u8::from(product.propagate_failure));
				encoder.u64(product.fields.len() as u64);
				for field in &product.fields {
					encoder.text(&field.name);
					encoder.u8(match field.cardinality {
						Cardinality::One => 1,
						Cardinality::Optional => 2,
						Cardinality::Many => 3,
					});
					match &field.value {
						FieldValue::Target { role, target, .. } => {
							encoder.u8(1);
							encoder.text(role);
							encoder.text(&hir.targets()[target.0].name);
						}
						FieldValue::CapturedTarget { capture, target } => {
							encoder.u8(3);
							encoder.u64(u64::from(*capture));
							encoder.text(&hir.targets()[target.0].name);
						}
					}
				}
			}
			TargetDefinition::Category(category) => {
				encoder.u8(2);
				encoder.u64(category.members.len() as u64);
				for member in &category.members {
					encoder.text(&hir.targets()[member.0].name);
				}
				match category.no_match {
					NoMatchPolicy::Unspecified => encoder.u8(0),
					NoMatchPolicy::Propagate => encoder.u8(1),
					NoMatchPolicy::Otherwise(target) => {
						encoder.u8(2);
						encoder.text(&hir.targets()[target.0].name);
					}
				}
				match category.failure {
					FailurePolicy::Unspecified => encoder.u8(0),
					FailurePolicy::Propagate => encoder.u8(1),
					FailurePolicy::RecoverWith(target) => {
						encoder.u8(2);
						encoder.text(&hir.targets()[target.0].name);
					}
				}
			}
		}
	}
	encoder.0.finalize().into()
}

fn format_source(tokens: TokenStream) -> Result<String, HirGenerateError> {
	syn::parse2::<syn::File>(tokens)
		.map(|file| {
			format!(
				"// @generated by pulsars-hir-builder. Do not edit by hand.\n\n{}",
				prettyplease::unparse(&file)
			)
		})
		.map_err(|error| HirGenerateError::InvalidGeneratedRust {
			message: error.to_string(),
		})
}

fn pascal_case(name: &str) -> String {
	name
		.split(|character: char| !character.is_alphanumeric())
		.filter(|word| !word.is_empty())
		.map(|word| {
			let mut characters = word.chars();
			match characters.next() {
				Some(first) => first.to_uppercase().collect::<String>() + characters.as_str(),
				None => String::new(),
			}
		})
		.collect()
}

fn value_ident(name: &str) -> Ident {
	rust_ident(&value_identifier(name)).expect("generated value identifier was validated")
}

fn value_identifier(name: &str) -> String {
	let mut value = name
		.chars()
		.map(|character| {
			if character.is_alphanumeric() {
				character.to_ascii_lowercase()
			} else {
				'_'
			}
		})
		.collect::<String>();
	while value.contains("__") {
		value = value.replace("__", "_");
	}
	value = value.trim_matches('_').to_owned();
	if is_keyword(&value) {
		value.push('_');
	}
	value
}

fn rust_ident(value: &str) -> Option<Ident> {
	syn::parse_str(value).ok()
}

fn is_keyword(value: &str) -> bool {
	matches!(
		value,
		"as"
			| "break"
			| "const"
			| "continue"
			| "crate"
			| "else"
			| "enum"
			| "extern"
			| "false"
			| "fn"
			| "for"
			| "if"
			| "impl"
			| "in"
			| "let"
			| "loop"
			| "match"
			| "mod"
			| "move"
			| "mut"
			| "pub"
			| "ref"
			| "return"
			| "self"
			| "Self"
			| "static"
			| "struct"
			| "super"
			| "trait"
			| "true"
			| "type"
			| "unsafe"
			| "use"
			| "where"
			| "while"
			| "async"
			| "await"
			| "dyn"
			| "abstract"
			| "become"
			| "box"
			| "do"
			| "final"
			| "macro"
			| "override"
			| "priv"
			| "typeof"
			| "unsized"
			| "virtual"
			| "yield"
			| "try"
	)
}
