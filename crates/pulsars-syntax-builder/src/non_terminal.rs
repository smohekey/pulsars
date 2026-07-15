use std::{
	cell::{Ref, RefCell},
	rc::Rc,
};

use crate::{Expression, Terminal};

#[derive(Clone, Debug)]
pub struct Rule(Rc<Inner>);

impl Rule {
	pub fn name(&self) -> &str {
		&self.0.name
	}

	/// The rule's body, or `None` if it was referenced but never bound (an
	/// undefined rule).
	pub(crate) fn expression(&self) -> Ref<'_, Option<Expression>> {
		self.0.expression.borrow()
	}

	/// Bind the rule's body. Internal: the public way to give a rule a body is
	/// [`crate::rule`], which binds through the memoizing [`crate::Grammar`].
	pub(crate) fn bind(&self, expression: impl Into<Expression>) {
		*self.0.expression.borrow_mut() = Some(expression.into());
	}

	/// Register `terminals` as recovery anchors for this rule: strong sync
	/// points that, when seen anywhere inside the rule (or its descendants),
	/// cause the resilient parser to abandon the broken construct and resume at
	/// the enclosing context rather than skipping the token as garbage.
	pub fn recover_on<'a>(&self, terminals: impl IntoIterator<Item = &'a Terminal>) {
		self
			.0
			.recovery
			.borrow_mut()
			.extend(terminals.into_iter().cloned());
	}

	pub(crate) fn recovery(&self) -> Ref<'_, Vec<Terminal>> {
		self.0.recovery.borrow()
	}

	/// **Pin** this rule to lexer `mode`: on entry the parser switches the active lexer
	/// mode to `mode` (and restores it on leaving). A rule that is *not* pinned
	/// **inherits** the mode active at its call site, so a rule shared between contexts
	/// (e.g. an `atom` reached from both statement position and inside a parenthesised
	/// expression) lexes correctly in each. `mode` must be a mode some terminal declares
	/// via [`Terminal::in_modes`]; every terminal in this rule's productions must be
	/// available in `mode` (checked at compile time). Pin the rule that *establishes* a
	/// context (the expression rule to a newline-insensitive mode; a nested block/tuple
	/// back to the default), and leave the shared rules between them unpinned.
	pub fn in_mode(&self, mode: &str) {
		*self.0.mode.borrow_mut() = Some(mode.to_owned());
	}

	/// The lexer mode this rule is pinned to, or `None` if it inherits its caller's mode.
	pub(crate) fn mode(&self) -> Option<String> {
		self.0.mode.borrow().clone()
	}

	/// Pointer identity of the rule, used as a stable key while compiling.
	/// Distinct rule handles are distinct rules even if they share a name; the
	/// memoizing [`crate::Grammar`] makes same-named references resolve to one handle.
	pub(crate) fn key(&self) -> usize {
		Rc::as_ptr(&self.0) as usize
	}
}

impl From<&Rule> for Expression {
	fn from(value: &Rule) -> Self {
		Expression::Rule(value.clone())
	}
}

#[derive(Debug)]
struct Inner {
	name: String,
	expression: RefCell<Option<Expression>>,
	recovery: RefCell<Vec<Terminal>>,
	/// `Some(mode name)` if this rule is pinned to a lexer mode (see [`Rule::in_mode`]);
	/// `None` if it inherits the active mode.
	mode: RefCell<Option<String>>,
}

pub(crate) fn non_terminal(name: impl AsRef<str>) -> Rule {
	Rule(Rc::new(Inner {
		name: name.as_ref().to_owned(),
		expression: RefCell::new(None),
		recovery: RefCell::new(Vec::new()),
		mode: RefCell::new(None),
	}))
}
