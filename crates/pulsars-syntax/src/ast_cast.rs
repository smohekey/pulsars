use crate::AstNode;

/// Compile-time evidence that `Target` is a possible typed interpretation of
/// `Source`.
///
/// Generated syntax implements this relation for category members. Runtime
/// code still performs an ordinary [`AstNode::cast`]; this trait prevents
/// downstream typed builders from declaring casts that can never succeed.
pub trait AstCastFrom<Source: AstNode>:
	AstNode<Kind = Source::Kind, Editor = Source::Editor>
{
}

impl<Node: AstNode> AstCastFrom<Node> for Node {}
