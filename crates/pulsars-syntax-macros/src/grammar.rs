use proc_macro2::{Ident, Span, TokenStream};
use quote::quote;
use syn::{parse::ParseStream, parse2, Result, Token};

mod kw {
	syn::custom_keyword!(token);
	syn::custom_keyword!(rule);
}

enum Item {
	Token(Ident),
	Rule { name: Ident, expr: AstExpr },
}

enum AstExpr {
	Ident(Ident),
	Alternate(Vec<AstExpr>),
	Sequence(Vec<AstExpr>),
	Repeat(RepeatKind, Box<AstExpr>),
}

enum RepeatKind {
	Star,
	Plus,
	Question,
}

struct GrammarInput(Vec<Item>);

impl syn::parse::Parse for GrammarInput {
	fn parse(input: ParseStream) -> Result<Self> {
		let mut items = Vec::new();

		while !input.is_empty() {
			let lookahead = input.lookahead1();

			if lookahead.peek(kw::token) {
				input.parse::<kw::token>()?;
				let name: Ident = input.parse()?;
				input.parse::<Token![;]>()?;
				items.push(Item::Token(name));
			} else if lookahead.peek(kw::rule) {
				input.parse::<kw::rule>()?;
				let name: Ident = input.parse()?;
				input.parse::<Token![=]>()?;
				let expr = parse_alternate(input)?;
				input.parse::<Token![;]>()?;
				items.push(Item::Rule { name, expr });
			} else {
				return Err(lookahead.error());
			}
		}

		Ok(GrammarInput(items))
	}
}

fn parse_alternate(input: ParseStream) -> Result<AstExpr> {
	let mut arms = vec![parse_sequence(input)?];

	while input.peek(Token![|]) {
		input.parse::<Token![|]>()?;
		arms.push(parse_sequence(input)?);
	}

	if arms.len() == 1 {
		Ok(arms.remove(0))
	} else {
		Ok(AstExpr::Alternate(arms))
	}
}

fn parse_sequence(input: ParseStream) -> Result<AstExpr> {
	let mut parts = vec![parse_postfix(input)?];

	while can_start_atom(input) {
		parts.push(parse_postfix(input)?);
	}

	if parts.len() == 1 {
		Ok(parts.remove(0))
	} else {
		Ok(AstExpr::Sequence(parts))
	}
}

fn parse_postfix(input: ParseStream) -> Result<AstExpr> {
	let atom = parse_atom(input)?;

	if input.peek(Token![*]) {
		input.parse::<Token![*]>()?;
		Ok(AstExpr::Repeat(RepeatKind::Star, Box::new(atom)))
	} else if input.peek(Token![+]) {
		input.parse::<Token![+]>()?;
		Ok(AstExpr::Repeat(RepeatKind::Plus, Box::new(atom)))
	} else if input.peek(Token![?]) {
		input.parse::<Token![?]>()?;
		Ok(AstExpr::Repeat(RepeatKind::Question, Box::new(atom)))
	} else {
		Ok(atom)
	}
}

fn parse_atom(input: ParseStream) -> Result<AstExpr> {
	if input.peek(syn::Ident) {
		Ok(AstExpr::Ident(input.parse()?))
	} else if input.peek(syn::token::Paren) {
		let content;
		syn::parenthesized!(content in input);
		parse_alternate(&content)
	} else {
		Err(input.error("expected identifier or '(' in grammar expression"))
	}
}

fn can_start_atom(input: ParseStream) -> bool {
	input.peek(syn::Ident) || input.peek(syn::token::Paren)
}

fn codegen_expr(
	expr: &AstExpr,
	token_names: &std::collections::HashSet<String>,
	rule_names: &std::collections::HashSet<String>,
) -> Result<TokenStream> {
	match expr {
		AstExpr::Ident(ident) => {
			let name = ident.to_string();

			if token_names.contains(&name) {
				let var = Ident::new(&format!("__tok_{name}"), Span::call_site());

				Ok(quote! { ::ll1ft_builder::Expression::Token(#var) })
			} else if rule_names.contains(&name) {
				let var = Ident::new(&format!("__rule_{name}"), Span::call_site());

				Ok(quote! { ::ll1ft_builder::Expression::Rule(#var) })
			} else {
				Err(syn::Error::new(
					ident.span(),
					format!("undefined token or rule `{name}`"),
				))
			}
		}
		AstExpr::Alternate(arms) => {
			let arm_ts: Result<Vec<_>> = arms
				.iter()
				.map(|a| codegen_expr(a, token_names, rule_names))
				.collect();
			let arm_ts = arm_ts?;

			Ok(quote! { ::ll1ft_builder::Expression::Alternate(vec![#(#arm_ts),*]) })
		}
		AstExpr::Sequence(parts) => {
			let part_ts: Result<Vec<_>> = parts
				.iter()
				.map(|p| codegen_expr(p, token_names, rule_names))
				.collect();
			let part_ts = part_ts?;

			Ok(quote! { ::ll1ft_builder::Expression::Sequence(vec![#(#part_ts),*]) })
		}
		AstExpr::Repeat(kind, inner) => {
			let inner_ts = codegen_expr(inner, token_names, rule_names)?;
			let range = match kind {
				RepeatKind::Star => quote! { 0..usize::MAX },
				RepeatKind::Plus => quote! { 1..usize::MAX },
				RepeatKind::Question => quote! { 0..2 },
			};

			Ok(quote! {
				::ll1ft_builder::Expression::Repeat(#range, ::std::boxed::Box::new(#inner_ts))
			})
		}
	}
}

pub fn grammar(input: TokenStream) -> Result<TokenStream> {
	let GrammarInput(items) = parse2(input)?;

	let mut token_names = std::collections::HashSet::new();
	let mut rule_names = std::collections::HashSet::new();

	for item in &items {
		match item {
			Item::Token(name) => {
				if !token_names.insert(name.to_string()) {
					return Err(syn::Error::new(
						name.span(),
						format!("duplicate token `{name}`"),
					));
				}
			}
			Item::Rule { name, .. } => {
				if !rule_names.insert(name.to_string()) {
					return Err(syn::Error::new(
						name.span(),
						format!("duplicate rule `{name}`"),
					));
				}
			}
		}
	}

	let mut struct_fields = quote! {};
	let mut pre_declare_stmts = quote! {};
	let mut token_stmts = quote! {};
	let mut define_stmts = quote! {};
	let mut output_fields = quote! {};

	// Pre-declare all rules first so their RuleRefs are available for all expressions,
	// including forward and mutually recursive references.
	for item in &items {
		if let Item::Rule { name, .. } = item {
			let var = Ident::new(&format!("__rule_{name}"), Span::call_site());
			let name_str = name.to_string();

			pre_declare_stmts = quote! {
				#pre_declare_stmts
				let #var = __grammar.pre_declare_rule(#name_str);
			};
		}
	}

	// Declare tokens, then define rule expressions, then build the output struct in
	// declaration order.
	for item in &items {
		match item {
			Item::Token(name) => {
				let var = Ident::new(&format!("__tok_{name}"), Span::call_site());
				let name_str = name.to_string();

				token_stmts = quote! {
					#token_stmts
					let #var = __grammar.token(#name_str);
				};

				struct_fields = quote! {
					#struct_fields
					#name: ::ll1ft_builder::TokenRef,
				};
				output_fields = quote! {
					#output_fields
					#name: #var,
				};
			}
			Item::Rule { name, expr } => {
				let var = Ident::new(&format!("__rule_{name}"), Span::call_site());
				let expr_ts = codegen_expr(expr, &token_names, &rule_names)?;

				define_stmts = quote! {
					#define_stmts
					__grammar.define_rule(#var, #expr_ts);
				};

				struct_fields = quote! {
					#struct_fields
					#name: ::ll1ft_builder::RuleRef,
				};
				output_fields = quote! {
					#output_fields
					#name: #var,
				};
			}
		}
	}

	Ok(quote! {
		{
			#[allow(non_snake_case)]
			struct __GrammarOutput {
				grammar: ::ll1ft_builder::Grammar,
				#struct_fields
			}

			let mut __grammar = ::ll1ft_builder::Grammar::new();
			#pre_declare_stmts
			#token_stmts
			#define_stmts

			#[allow(non_snake_case)]
			__GrammarOutput {
				grammar: __grammar,
				#output_fields
			}
		}
	})
}
