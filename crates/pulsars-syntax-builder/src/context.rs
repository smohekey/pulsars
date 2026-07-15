use std::{any::Any, cell::RefCell, collections::HashMap};

use scoped_tls_hkt::scoped_thread_local;

use crate::{
	language::{IsComplete, LanguageBuilder},
	non_terminal::non_terminal,
	Expression, Language, LanguageError, Rule, Terminal,
};

scoped_thread_local!(static CONTEXT: Grammar);

/// The ambient, memoizing context for building a grammar in the functional
/// rule-per-function style: each rule (and terminal) is a function that returns
/// its handle, and the context guarantees one handle per name.
///
/// A grammar runs its construction inside [`Grammar::build`], then uses the
/// free [`rule`]/[`node`]/[`terminal`] functions (which read the ambient context)
/// to build rules, and [`with_config`] to reach its grammar-specific config. The
/// config is type-erased so this — and the single thread-local backing it — is not
/// generic and lives entirely here; any grammar reuses it.
///
/// Memoization is **mandatory**, not an optimization: rule and terminal identity is
/// `Rc` pointer identity ([`Rule`] / [`Terminal`] are `Rc` handles), so a
/// function that minted a fresh handle on each call would create multiple distinct
/// same-named symbols and break the grammar.
pub struct Grammar {
	config: Box<dyn Any>,
	rules: RefCell<HashMap<String, Rule>>,
	terminals: RefCell<HashMap<String, Terminal>>,
}

impl Grammar {
	/// Build a [`Language`] with the ambient grammar context established for the
	/// duration of `configure`.
	///
	/// `configure` receives a fresh [`Language`] builder and returns it with the
	/// root rule (and name/trivia) set; `build` calls `.build()` on it internally.
	/// The grammar-specific `config` payload (e.g. a dialect selector) is reachable
	/// from anywhere inside `configure` — including the rule functions that the
	/// `.root(…)` argument transitively calls — via [`with_config`].
	pub fn build<Config, State, Configure>(
		config: Config,
		configure: Configure,
	) -> Result<Language, LanguageError>
	where
		Config: 'static,
		State: IsComplete,
		Configure: FnOnce(LanguageBuilder) -> LanguageBuilder<State>,
	{
		let context = Grammar {
			config: Box::new(config),
			rules: RefCell::new(HashMap::new()),
			terminals: RefCell::new(HashMap::new()),
		};
		CONTEXT.set(&context, || configure(Language::builder()).build())
	}

	/// Memoized rule construction with **tie-the-knot** ordering.
	///
	/// The handle is created and inserted into the memo *before* `build` runs, so a
	/// (possibly indirect) reference back to this rule from within `build` resolves
	/// to the in-progress handle rather than recursing forever — this is what lets
	/// the grammar's mutual recursion terminate. `build` receives the rule's own
	/// handle as `me`, so a direct self-reference can use it without a second lookup.
	fn memo_rule(&self, name: &str, build: impl FnOnce(&Rule) -> Expression) -> Rule {
		// Bind the lookup to a local so the `Ref` borrow is released before the
		// `borrow_mut()` below (a held shared borrow would panic on the insert).
		let existing = self.rules.borrow().get(name).cloned();
		if let Some(nt) = existing {
			return nt;
		}
		let nt = non_terminal(name);
		self.rules.borrow_mut().insert(name.to_owned(), nt.clone());
		let body = build(&nt);
		nt.bind(body);
		nt
	}

	/// Memoized **bodyless** rule (a node kind with no production of its own — e.g.
	/// a Pratt operator-product rule the climb fills in).
	fn memo_node(&self, name: &str) -> Rule {
		let existing = self.rules.borrow().get(name).cloned();
		if let Some(nt) = existing {
			return nt;
		}
		let nt = non_terminal(name);
		self.rules.borrow_mut().insert(name.to_owned(), nt.clone());
		nt
	}

	/// Memoized terminal construction. Terminals are acyclic, so (unlike a rule) the
	/// handle is inserted *after* `build`.
	fn memo_terminal(&self, name: &str, build: impl FnOnce() -> Terminal) -> Terminal {
		let existing = self.terminals.borrow().get(name).cloned();
		if let Some(terminal) = existing {
			return terminal;
		}
		let terminal = build();
		self
			.terminals
			.borrow_mut()
			.insert(name.to_owned(), terminal.clone());
		terminal
	}
}

/// Access the grammar-specific config payload set by [`Grammar::build`].
/// Panics if called outside a `scope`, or with a `Config` type that does not match
/// the one the scope was opened with.
pub fn with_config<Config: 'static, R>(f: impl FnOnce(&Config) -> R) -> R {
	CONTEXT.with(|cx| {
		let config = cx
			.config
			.downcast_ref::<Config>()
			.expect("grammar config type mismatch");
		f(config)
	})
}

/// Memoized rule construction in the ambient [`Grammar`]. See
/// [`Grammar::build`].
pub fn rule(name: &str, build: impl FnOnce(&Rule) -> Expression) -> Rule {
	CONTEXT.with(|cx| cx.memo_rule(name, build))
}

/// A memoized bodyless node rule (a Pratt operator-product kind).
pub fn node(name: &str) -> Rule {
	CONTEXT.with(|cx| cx.memo_node(name))
}

/// Memoized terminal construction in the ambient [`Grammar`].
pub fn terminal(name: &str, build: impl FnOnce() -> Terminal) -> Terminal {
	CONTEXT.with(|cx| cx.memo_terminal(name, build))
}
