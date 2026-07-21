mod codegen;
mod compile;
mod context;
mod expression;
mod language;
mod language_error;
mod non_terminal;
mod roles;
mod terminal;

pub use self::{
	context::{node, rule, terminal, with_config, Grammar},
	expression::{
		alt, call, cast, category, index, infix, infix_rep, infix_rep_trailing, infix_seq, member,
		name_slot, named, named_as, opt, opt_greedy, optional_index, postfix, postfix_guarded,
		postfix_no_break, pratt, prefix, repeat, repeat1, seq, tail_led, ternary, Expression,
		OperatorPosition, Pratt, PrattOperator, PrattRole, RoleSlot,
	},
	language::Language,
	language_error::{Conflict, LanguageError, RoleCollision},
	non_terminal::Rule,
	roles::{Cardinality, Role, RoleTarget},
	terminal::{
		adjacent, adjacent_gap, all, any, assert, break_before, named_regex, named_token,
		no_break_before, not, not_followed_by_one_of, not_when_followed_by, regex, token, token_in,
		trivia_regex, Guard, Terminal,
	},
};

// The compiled-table types live in the runtime crate; re-export them so the
// builder's public API (and consumers) get them from one place.
pub use pulsars_syntax::{DeserializeError, Event, ParseTable, TriviaPolicy};

pub(crate) use pulsars_syntax::{
	LedForm, PrattAtom, PrattLed, PrattPrefix, PrattSpec, Predicate, Symbol,
};
