//! AST to pre-syntax: ghost and proof declarations, propositions, and
//! tactics, node for node, with byte spans into the source file.
//!
//! Names keep the spelling the user wrote unless the resolver bound them to
//! a global declaration, in which case they carry that declaration's full
//! FOL path (`ns::name`), so imports and aliases reach the elaborator and
//! the reflector unchanged.

use std::collections::BTreeMap;

use fol_parser::ast::{
    AstNode, BinaryOperator, CallSurface, Connective, FolType, FunOption, Generic as AstGeneric,
    IntSize, Literal, LogClause, Parameter, Pattern as AstPattern, ProofBlock, Quantifier,
    SyntaxIndex, SyntaxNodeId, Tactic as AstTactic, TacticArg, ThmOption, TypeDefinition,
    UnaryOperator, WhenCase,
};

use super::source::SourceText;
use crate::pre::*;

/// A construct the proof front end cannot express, with where it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConvertError {
    pub span: Span,
    pub message: String,
}

/// Full FOL paths of resolved global references, by syntax node.
pub type CanonMap = BTreeMap<SyntaxNodeId, Vec<String>>;

pub struct Converter<'a> {
    pub src: &'a SourceText,
    pub index: &'a SyntaxIndex,
    pub canon: &'a CanonMap,
    /// The namespace being converted; names declared in it stay as written.
    pub namespace: Vec<String>,
    pub errors: Vec<ConvertError>,
}

type R<T> = Result<T, ConvertError>;

fn is_loop_receiver_type(r: &FolType) -> bool {
    match r {
        FolType::QualifiedNamed { path } => path.segments.last().is_some_and(|s| {
            s.starts_with("loop") && s.len() > 4 && s[4..].bytes().all(|b| b.is_ascii_digit())
        }),
        _ => false,
    }
}

fn cerr<T>(span: Span, message: impl Into<String>) -> R<T> {
    Err(ConvertError {
        span,
        message: message.into(),
    })
}

fn join(a: Span, b: Span) -> Span {
    if a.is_empty() {
        return b;
    }
    if b.is_empty() {
        return a;
    }
    Span::new(a.start.min(b.start), a.end.max(b.end))
}

impl<'a> Converter<'a> {
    pub fn new(src: &'a SourceText, index: &'a SyntaxIndex, canon: &'a CanonMap) -> Converter<'a> {
        Converter {
            src,
            index,
            canon,
            namespace: Vec::new(),
            errors: Vec::new(),
        }
    }

    /// The byte span of a syntax node's token.
    pub fn span_of(&self, id: Option<SyntaxNodeId>) -> Option<Span> {
        let o = self.index.origin(id?)?;
        let start = self.src.offset(o.line, o.column);
        Some(Span::new(start, self.src.advance(start, o.length.max(1))))
    }

    fn span_or(&self, id: Option<SyntaxNodeId>, fb: Span) -> Span {
        self.span_of(id).unwrap_or(fb)
    }

    fn path_of(&self, id: Option<SyntaxNodeId>, written: &[String], span: Span) -> Path {
        let segments = match id.and_then(|i| self.canon.get(&i)) {
            Some(full) if full[..full.len() - 1] != self.namespace[..] => full.clone(),
            _ => written.to_vec(),
        };
        Path { segments, span }
    }

    // ------------------------------------------------------------- decls

    /// The pre declaration of an erased (`thm` or `[gho]`) AST declaration.
    pub fn decl(&mut self, node: &AstNode) -> Option<Decl> {
        match self.decl_inner(node) {
            Ok(d) => d,
            Err(e) => {
                self.errors.push(e);
                None
            }
        }
    }

    fn decl_inner(&mut self, node: &AstNode) -> R<Option<Decl>> {
        Ok(Some(match node {
            AstNode::Commented { node, .. } => return self.decl_inner(node),
            AstNode::ThmDecl {
                syntax_id,
                options,
                receiver_type,
                standard,
                generics,
                name,
                params,
                statement,
                proof,
                ..
            } => {
                let nspan = self.span_or(*syntax_id, Span::default());
                let start = self
                    .src
                    .rfind_word(nspan.start, "thm")
                    .unwrap_or(nspan.start);
                let proof = match proof {
                    Some(p) => Some(self.proof(p, nspan)?),
                    None => None,
                };
                let end = match &proof {
                    Some(p) => self.src.scan_to(p.span.end, b';'),
                    None => self.src.scan_to(nspan.end, b';'),
                };
                let mut opts = ThmOptions::default();
                for o in options {
                    match o {
                        ThmOption::Export => opts.exp = true,
                        ThmOption::Hidden => {}
                        ThmOption::Axiom => opts.axm = true,
                        ThmOption::Simp => opts.smp = true,
                        ThmOption::Limit(n) => opts.lim = Some(*n),
                    }
                }
                let mut ps = Vec::new();
                if let Some(r) = receiver_type {
                    let is_contract_override = standard.is_none()
                        && (name == "spec" || (name == "inv" && is_loop_receiver_type(r)));
                    if !is_contract_override {
                        ps.push(Param {
                            name: Ident::new("self", nspan),
                            ty: self.ty(r, nspan)?,
                        });
                    }
                }
                ps.extend(self.params(params, nspan)?);
                Decl {
                    kind: DeclKind::Thm(ThmDecl {
                        name: Ident::new(name, nspan),
                        opts,
                        generics: self.generics(generics, nspan),
                        params: ps,
                        prop: self.term(statement, nspan)?,
                        proof,
                    }),
                    span: Span::new(start, end),
                }
            }
            AstNode::FunDecl {
                syntax_id,
                options,
                generics,
                name,
                params,
                return_type,
                body,
                ..
            } => {
                let nspan = self.span_or(*syntax_id, Span::default());
                let ret = match return_type {
                    Some(t) => self.ty(t, nspan)?,
                    None => return cerr(nspan, "a `fun[gho]` declares its result type"),
                };
                let mut dec = None;
                for o in options {
                    if let FunOption::Decreases(m) = o {
                        dec = Some(self.term(m, nspan)?);
                    }
                }
                let body = self.body_term(body, nspan)?;
                let start = self
                    .src
                    .rfind_word(nspan.start, "fun")
                    .unwrap_or(nspan.start);
                let end = self.src.scan_to(body.span.end, b';');
                Decl {
                    kind: DeclKind::Fun(FunDecl {
                        name: Ident::new(name, nspan),
                        generics: self.generics(generics, nspan),
                        params: self.params(params, nspan)?,
                        ret,
                        body,
                        dec,
                    }),
                    span: Span::new(start, end.max(nspan.end)),
                }
            }
            AstNode::LogDecl {
                syntax_id,
                generics,
                name,
                params,
                clauses,
                ..
            } => {
                let nspan = self.span_or(*syntax_id, Span::default());
                let clauses = self.clauses(clauses, nspan)?;
                let start = self
                    .src
                    .rfind_word(nspan.start, "log")
                    .unwrap_or(nspan.start);
                let open = self.src.find_byte(nspan.end, b'=').unwrap_or(nspan.end);
                let end = self.src.scan_to(open, b';');
                Decl {
                    kind: DeclKind::Log(LogDecl {
                        name: Ident::new(name, nspan),
                        generics: self.generics(generics, nspan),
                        params: self.params(params, nspan)?,
                        clauses,
                    }),
                    span: Span::new(start, end),
                }
            }
            AstNode::TypeDecl {
                syntax_id,
                generics,
                name,
                type_def,
                ..
            } => {
                let nspan = self.span_or(*syntax_id, Span::default());
                let body = match type_def {
                    TypeDefinition::Entry {
                        variants,
                        variant_meta,
                        variant_order,
                        ..
                    } => {
                        let mut ctors = Vec::new();
                        for v in variant_order {
                            if let Some(Some(_)) = variants.get(v) {
                                return cerr(
                                    nspan,
                                    format!("ghost constructor `{v}` takes named fields `con {v}(x: T)`"),
                                );
                            }
                            let fields = match variant_meta.get(v) {
                                Some(m) => self.params(&m.fields, nspan)?,
                                None => Vec::new(),
                            };
                            let span = fields.first().map(|f| f.name.span).unwrap_or(nspan);
                            ctors.push(Ctor {
                                name: Ident::new(v, span),
                                fields,
                                span,
                            });
                        }
                        TypeBody::Ent(ctors)
                    }
                    TypeDefinition::Record {
                        fields,
                        field_order,
                        ..
                    } => {
                        let mut out = Vec::new();
                        for f in field_order {
                            let Some(t) = fields.get(f) else { continue };
                            out.push(Param {
                                name: Ident::new(f, nspan),
                                ty: self.ty(t, nspan)?,
                            });
                        }
                        TypeBody::Rec(out)
                    }
                    TypeDefinition::Alias { .. } => {
                        return cerr(nspan, "a `typ[gho]` is an `ent` or a `rec`")
                    }
                };
                let start = self
                    .src
                    .rfind_word(nspan.start, "typ")
                    .unwrap_or(nspan.start);
                let open = self.src.find_byte(nspan.end, b'=').unwrap_or(nspan.end);
                let end = self.src.scan_to(open, b';');
                Decl {
                    kind: DeclKind::Type(TypeDecl {
                        name: Ident::new(name, nspan),
                        generics: self.generics(generics, nspan),
                        body,
                    }),
                    span: Span::new(start, end),
                }
            }
            _ => return Ok(None),
        }))
    }

    fn generics(&self, gs: &[AstGeneric], fb: Span) -> Vec<Generic> {
        gs.iter()
            .map(|g| Generic {
                name: Ident::new(&g.name, fb),
                bounds: g
                    .constraints
                    .iter()
                    .filter(|c| c.named_text().is_some())
                    .filter_map(|c| self.ty(c, fb).ok())
                    .collect(),
            })
            .collect()
    }

    fn params(&self, ps: &[Parameter], fb: Span) -> R<Vec<Param>> {
        ps.iter()
            .map(|p| {
                let span = self.span_or(p.syntax_id, fb);
                Ok(Param {
                    name: Ident::new(&p.name, span),
                    ty: self.ty(&p.param_type, span)?,
                })
            })
            .collect()
    }

    fn clauses(&self, cs: &[LogClause], fb: Span) -> R<Vec<Clause>> {
        let mut out = Vec::new();
        for (i, c) in cs.iter().enumerate() {
            let lspan = self.span_or(c.syntax_id, fb);
            let label = c.label.clone().unwrap_or_else(|| format!("c{i}"));
            let prop = self.term(&c.body, lspan)?;
            out.push(Clause {
                label: Ident::new(&label, lspan),
                span: join(lspan, prop.span),
                prop,
            });
        }
        Ok(out)
    }

    // ------------------------------------------------------------- types

    pub fn ty(&self, t: &FolType, fb: Span) -> R<Term> {
        let name = |s: &str| Term::new(TermKind::Name(Path::single(s, fb)), fb);
        Ok(match t {
            FolType::Int { size, signed } => {
                use fol_types::IntWidth as W;
                let w = match (size, signed) {
                    (None, _) | (Some(IntSize::I64), true) => W::I64,
                    (Some(IntSize::I64), false) => W::U64,
                    (Some(IntSize::I8), true) => W::I8,
                    (Some(IntSize::I16), true) => W::I16,
                    (Some(IntSize::I32), true) => W::I32,
                    (Some(IntSize::I128), true) => W::I128,
                    (Some(IntSize::Arch), true) => W::Arch,
                    (Some(IntSize::I8), false) => W::U8,
                    (Some(IntSize::I16), false) => W::U16,
                    (Some(IntSize::I32), false) => W::U32,
                    (Some(IntSize::I128), false) => W::U128,
                    (Some(IntSize::Arch), false) => W::UArch,
                };
                name(w.fol_spelling())
            }
            FolType::Bool => name("bol"),
            FolType::Char { .. } => name("chr"),
            FolType::Float { .. } => name("flt"),
            FolType::Vector { element_type }
            | FolType::Sequence { element_type }
            | FolType::Array { element_type, .. } => Term::new(
                TermKind::Inst {
                    func: Box::new(name("lst")),
                    args: vec![self.ty(element_type, fb)?],
                },
                fb,
            ),
            FolType::Optional { inner } => Term::new(
                TermKind::Inst {
                    func: Box::new(name("opt")),
                    args: vec![self.ty(inner, fb)?],
                },
                fb,
            ),
            FolType::Relation { columns } => Term::new(
                TermKind::Inst {
                    func: Box::new(name("rel")),
                    args: columns
                        .iter()
                        .map(|c| self.ty(c, fb))
                        .collect::<R<Vec<_>>>()?,
                },
                fb,
            ),
            FolType::Generic { name: n, .. } => name(n),
            FolType::Named { syntax_id, name: n } => {
                let span = self.span_or(*syntax_id, fb);
                self.type_text(n, *syntax_id, span)?
            }
            FolType::QualifiedNamed { path } => {
                let span = self.span_or(path.syntax_id, fb);
                Term::new(
                    TermKind::Name(self.path_of(path.final_syntax_id, &path.segments, span)),
                    span,
                )
            }
            FolType::Function {
                params,
                return_type,
                ..
            } => {
                let mut acc = self.ty(return_type, fb)?;
                for p in params.iter().rev() {
                    acc = Term::new(
                        TermKind::Binary {
                            op: BinOp::Imp,
                            lhs: Box::new(self.ty(p, fb)?),
                            rhs: Box::new(acc),
                        },
                        fb,
                    );
                }
                acc
            }
            other => return cerr(fb, format!("the type `{other:?}` has no proof model")),
        })
    }

    /// `name` or `name[arg, ...]` as the parser spells named types.
    fn type_text(&self, text: &str, id: Option<SyntaxNodeId>, span: Span) -> R<Term> {
        let text = text.trim();
        let (base, args) = match text.find('[') {
            Some(i) if text.ends_with(']') => (&text[..i], split_top(&text[i + 1..text.len() - 1])),
            _ => (text, Vec::new()),
        };
        let head = if base == "prp" {
            Term::new(TermKind::Prp, span)
        } else {
            let written: Vec<String> = base.split("::").map(str::to_string).collect();
            Term::new(TermKind::Name(self.path_of(id, &written, span)), span)
        };
        if args.is_empty() {
            return Ok(head);
        }
        let args = args
            .iter()
            .map(|a| self.type_text(a, None, span))
            .collect::<R<Vec<_>>>()?;
        Ok(Term::new(
            TermKind::Inst {
                func: Box::new(head),
                args,
            },
            span,
        ))
    }

    // ------------------------------------------------------------- terms

    /// The expression a ghost body or `when` arm consists of.
    fn body_term(&self, body: &[AstNode], fb: Span) -> R<Term> {
        let nodes: Vec<&AstNode> = body
            .iter()
            .filter(|n| !matches!(n, AstNode::Comment { .. }))
            .collect();
        match nodes.as_slice() {
            [one] => self.term(one, fb),
            [] => cerr(fb, "a ghost body is one expression"),
            _ => cerr(fb, "a ghost body is one expression, not statements"),
        }
    }

    pub fn term(&self, node: &AstNode, fb: Span) -> R<Term> {
        let t = |kind: TermKind, span: Span| Ok(Term::new(kind, span));
        match node {
            AstNode::Commented { node, .. } => self.term(node, fb),
            AstNode::Literal(l) => match l {
                Literal::Integer(n) => t(TermKind::Num(n.to_string()), fb),
                Literal::Boolean(b) => t(TermKind::Bool(*b), fb),
                Literal::String(s) => t(TermKind::Str(s.clone()), fb),
                Literal::Character(c) => t(TermKind::Str(c.to_string()), fb),
                _ => cerr(fb, "this literal has no proof model"),
            },
            AstNode::Identifier { syntax_id, name } => {
                let span = self.span_or(*syntax_id, fb);
                if name == "prp" {
                    return t(TermKind::Prp, span);
                }
                if name == "_" {
                    return t(TermKind::Hole, span);
                }
                t(
                    TermKind::Name(self.path_of(*syntax_id, std::slice::from_ref(name), span)),
                    span,
                )
            }
            AstNode::QualifiedIdentifier { path } => {
                let span = join(
                    self.span_or(path.syntax_id, fb),
                    self.span_or(path.final_syntax_id, fb),
                );
                let id = path.final_syntax_id.or(path.syntax_id);
                t(TermKind::Name(self.path_of(id, &path.segments, span)), span)
            }
            AstNode::Wildcard { syntax_id } => t(TermKind::Hole, self.span_or(*syntax_id, fb)),
            AstNode::FunctionCall {
                syntax_id,
                surface,
                name,
                type_args,
                args,
            } => {
                let span = self.span_or(*syntax_id, fb);
                let head_path = match surface {
                    CallSurface::DotIntrinsic => Path::single(&format!(".{name}"), span),
                    _ => self.path_of(*syntax_id, std::slice::from_ref(name), span),
                };
                let mut head = Term::new(TermKind::Name(head_path), span);
                if !type_args.is_empty() {
                    let ts = type_args
                        .iter()
                        .map(|a| self.ty(a, span))
                        .collect::<R<Vec<_>>>()?;
                    head = Term::new(
                        TermKind::Inst {
                            func: Box::new(head),
                            args: ts,
                        },
                        span,
                    );
                }
                self.apply(head, args, span)
            }
            AstNode::QualifiedFunctionCall {
                path,
                type_args,
                args,
            } => {
                let span = join(
                    self.span_or(path.syntax_id, fb),
                    self.span_or(path.final_syntax_id, fb),
                );
                let id = path.final_syntax_id.or(path.syntax_id);
                let mut head =
                    Term::new(TermKind::Name(self.path_of(id, &path.segments, span)), span);
                if !type_args.is_empty() {
                    let ts = type_args
                        .iter()
                        .map(|a| self.ty(a, span))
                        .collect::<R<Vec<_>>>()?;
                    head = Term::new(
                        TermKind::Inst {
                            func: Box::new(head),
                            args: ts,
                        },
                        span,
                    );
                }
                self.apply(head, args, span)
            }
            AstNode::Invoke { callee, args } => {
                let head = self.term(callee, fb)?;
                let span = head.span;
                self.apply(head, args, span)
            }
            AstNode::BinaryOp { op, left, right } => {
                let op = match op {
                    BinaryOperator::Add => BinOp::Add,
                    BinaryOperator::Sub => BinOp::Sub,
                    BinaryOperator::Mul => BinOp::Mul,
                    BinaryOperator::Div => BinOp::Div,
                    BinaryOperator::Mod => BinOp::Mod,
                    BinaryOperator::Eq => BinOp::Eq,
                    BinaryOperator::Ne => BinOp::Ne,
                    BinaryOperator::Lt => BinOp::Lt,
                    BinaryOperator::Le => BinOp::Le,
                    BinaryOperator::Gt => BinOp::Gt,
                    BinaryOperator::Ge => BinOp::Ge,
                    BinaryOperator::And => BinOp::And,
                    BinaryOperator::Or => BinOp::Or,
                    BinaryOperator::Xor => BinOp::Xor,
                    other => return cerr(fb, format!("`{other:?}` has no proof model")),
                };
                self.binary(op, left, right, fb)
            }
            AstNode::Connective { op, left, right } => {
                let op = match op {
                    Connective::Implies => BinOp::Imp,
                    Connective::Iff => BinOp::Iff,
                };
                self.binary(op, left, right, fb)
            }
            AstNode::UnaryOp { op, operand } => {
                let op = match op {
                    UnaryOperator::Not => UnOp::Not,
                    UnaryOperator::Neg => UnOp::Neg,
                    other => return cerr(fb, format!("`{other:?}` has no proof model")),
                };
                let x = self.term(operand, fb)?;
                let span = x.span;
                t(
                    TermKind::Unary {
                        op,
                        operand: Box::new(x),
                    },
                    span,
                )
            }
            AstNode::Quantified {
                syntax_id,
                quantifier,
                binders,
                body,
            } => {
                let span = self.span_or(*syntax_id, fb);
                let binders = self
                    .params(binders, span)?
                    .into_iter()
                    .map(|p| Binder {
                        name: p.name,
                        ty: p.ty,
                    })
                    .collect();
                let body = self.term(body, span)?;
                let full = join(span, body.span);
                t(
                    TermKind::Quant {
                        quant: match quantifier {
                            Quantifier::All => Quant::All,
                            Quantifier::Exi => Quant::Exi,
                        },
                        binders,
                        body: Box::new(body),
                    },
                    full,
                )
            }
            AstNode::When {
                expr,
                cases,
                default,
            } => self.when(expr, cases, default.as_deref(), fb),
            AstNode::ContainerLiteral { elements, .. } => {
                let items = elements
                    .iter()
                    .map(|e| self.term(e, fb))
                    .collect::<R<Vec<_>>>()?;
                let span = items.iter().fold(Span::default(), |s, i| join(s, i.span));
                t(
                    TermKind::Seq(items),
                    if span.is_empty() { fb } else { span },
                )
            }
            AstNode::AnonymousFun {
                syntax_id,
                params,
                return_type,
                body,
                ..
            } => {
                let span = self.span_or(*syntax_id, fb);
                let binders = self
                    .params(params, span)?
                    .into_iter()
                    .map(|p| Binder {
                        name: p.name,
                        ty: p.ty,
                    })
                    .collect();
                let mut body = self.body_term(body, span)?;
                if let Some(rt) = return_type {
                    let ty = self.ty(rt, span)?;
                    let bspan = body.span;
                    body = Term::new(
                        TermKind::Ascribe {
                            term: Box::new(body),
                            ty: Box::new(ty),
                        },
                        bspan,
                    );
                }
                let full = join(span, body.span);
                t(
                    TermKind::Lambda {
                        binders,
                        body: Box::new(body),
                    },
                    full,
                )
            }
            AstNode::MethodCall {
                syntax_id,
                object,
                method,
                args,
            } => {
                let base = self.term(object, fb)?;
                let mspan = self.span_or(*syntax_id, base.span);
                let span = join(base.span, mspan);
                let head = Term::new(
                    TermKind::Field {
                        base: Box::new(base),
                        field: Ident::new(method, mspan),
                    },
                    span,
                );
                self.apply(head, args, span)
            }
            AstNode::FieldAccess { object, field } => {
                let base = self.term(object, fb)?;
                let span = base.span;
                t(
                    TermKind::Field {
                        base: Box::new(base),
                        field: Ident::new(field, span),
                    },
                    span,
                )
            }
            AstNode::Block { statements, .. } => self.body_term(statements, fb),
            AstNode::Return {
                value: Some(v),
                syntax_id,
            } => self.term(v, self.span_or(*syntax_id, fb)),
            AstNode::Pattern(_) => cerr(fb, "a pattern is not a term"),
            _ => cerr(fb, "this expression has no proof model"),
        }
    }

    fn apply(&self, head: Term, args: &[AstNode], span: Span) -> R<Term> {
        if args.is_empty() {
            return Ok(head);
        }
        let args = args
            .iter()
            .map(|a| self.term(a, span))
            .collect::<R<Vec<_>>>()?;
        let full = args.iter().fold(span, |s, a| join(s, a.span));
        Ok(Term::new(
            TermKind::App {
                func: Box::new(head),
                args,
            },
            full,
        ))
    }

    fn binary(&self, op: BinOp, left: &AstNode, right: &AstNode, fb: Span) -> R<Term> {
        let lhs = self.term(left, fb)?;
        let rhs = self.term(right, fb)?;
        let span = join(lhs.span, rhs.span);
        Ok(Term::new(
            TermKind::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            span,
        ))
    }

    fn when(
        &self,
        expr: &AstNode,
        cases: &[WhenCase],
        default: Option<&[AstNode]>,
        fb: Span,
    ) -> R<Term> {
        let scrutinee_is_unit = cases.iter().all(|c| matches!(c, WhenCase::Case { .. }));
        if scrutinee_is_unit && !cases.is_empty() {
            let Some(default) = default else {
                return cerr(fb, "a ghost `if` needs an `else`");
            };
            let mut acc = self.body_term(default, fb)?;
            for c in cases.iter().rev() {
                if let WhenCase::Case { condition, body } = c {
                    let cond = self.term(condition, fb)?;
                    let then_ = self.body_term(body, fb)?;
                    let span = join(cond.span, acc.span);
                    acc = Term::new(
                        TermKind::If {
                            cond: Box::new(cond),
                            then_: Box::new(then_),
                            else_: Box::new(acc),
                        },
                        span,
                    );
                }
            }
            return Ok(acc);
        }
        let scrutinee = self.term(expr, fb)?;
        let mut arms = Vec::new();
        for c in cases {
            let (pat, body) = match c {
                WhenCase::Is {
                    value: AstNode::Pattern(p),
                    body,
                } => (self.pattern(p, scrutinee.span), body),
                WhenCase::Is {
                    value: AstNode::Literal(Literal::Integer(n)),
                    body,
                } => (
                    Pattern {
                        kind: PatternKind::Num(n.to_string()),
                        span: scrutinee.span,
                    },
                    body,
                ),
                _ => {
                    return cerr(
                        scrutinee.span,
                        "a ghost `when` arm is `is pattern -> value`",
                    )
                }
            };
            let body = self.body_term(body, pat.span)?;
            let span = join(pat.span, body.span);
            arms.push(WhenArm { pat, body, span });
        }
        if let Some(d) = default {
            let body = self.body_term(d, scrutinee.span)?;
            arms.push(WhenArm {
                pat: Pattern {
                    kind: PatternKind::Default,
                    span: body.span,
                },
                span: body.span,
                body,
            });
        }
        let span = arms.iter().fold(scrutinee.span, |s, a| join(s, a.span));
        Ok(Term::new(
            TermKind::When {
                scrutinee: Box::new(scrutinee),
                arms,
            },
            span,
        ))
    }

    pub fn pattern(&self, p: &AstPattern, fb: Span) -> Pattern {
        match p {
            AstPattern::Wildcard => Pattern {
                kind: PatternKind::Wild,
                span: fb,
            },
            AstPattern::Name { name, syntax_id } => {
                let span = self.span_or(*syntax_id, fb);
                Pattern {
                    kind: PatternKind::Name(Ident::new(name, span)),
                    span,
                }
            }
            AstPattern::Number { value, syntax_id } => Pattern {
                kind: PatternKind::Num(value.clone()),
                span: self.span_or(*syntax_id, fb),
            },
            AstPattern::Constructor { path, fields } => {
                let span = self.span_or(path.syntax_id, fb);
                let args: Vec<Pattern> = fields.iter().map(|f| self.pattern(f, span)).collect();
                let full = args.iter().fold(span, |s, a| join(s, a.span));
                Pattern {
                    kind: PatternKind::Ctor {
                        path: Path {
                            segments: path.segments.clone(),
                            span,
                        },
                        args,
                    },
                    span: full,
                }
            }
        }
    }

    // ------------------------------------------------------------- tactics

    fn proof(&self, p: &ProofBlock, fb: Span) -> R<Proof> {
        let kw = self.span_or(p.syntax_id, fb);
        let end = self.src.scan_to(kw.end, b'}');
        let tactics = p
            .tactics
            .iter()
            .map(|t| self.tactic(t, kw))
            .collect::<R<Vec<_>>>()?;
        Ok(Proof {
            tactics,
            span: Span::new(kw.start, end),
        })
    }

    fn tactic(&self, t: &AstTactic, fb: Span) -> R<Tactic> {
        let nspan = self.span_or(t.syntax_id, fb);
        let end = self.src.scan_to(nspan.end, b';');
        let span = Span::new(nspan.start, end.max(nspan.end));
        let mut options = Vec::new();
        for o in &t.options {
            options.push(TacOption {
                name: Ident::new(&o.name, nspan),
                value: match &o.value {
                    Some(v) => Some(self.term(v, nspan)?),
                    None => None,
                },
            });
        }
        let mut args = Vec::new();
        for a in &t.args {
            args.push(match a {
                TacticArg::Term(node) => {
                    let x = self.term(node, span)?;
                    TacArg {
                        span: x.span,
                        kind: TacArgKind::Term(x),
                    }
                }
                TacticArg::Binding {
                    name,
                    syntax_id,
                    statement,
                    value,
                } => {
                    let bspan = self.span_or(*syntax_id, span);
                    let ty = match statement {
                        Some(s) => Some(self.term(s, bspan)?),
                        None => None,
                    };
                    let value = match value {
                        Some(v) => Some(self.term(v, bspan)?),
                        None => None,
                    };
                    let full = [&ty, &value]
                        .iter()
                        .filter_map(|x| x.as_ref().map(|t| t.span))
                        .fold(bspan, join);
                    TacArg {
                        kind: TacArgKind::Decl {
                            name: Ident::new(name, bspan),
                            ty,
                            value,
                        },
                        span: full,
                    }
                }
            });
        }
        let mut arms = Vec::new();
        for arm in &t.arms {
            let pat = self.pattern(&arm.pattern, span);
            let body = arm
                .body
                .iter()
                .map(|b| self.tactic(b, span))
                .collect::<R<Vec<_>>>()?;
            let aspan = body.iter().fold(pat.span, |s, b| join(s, b.span));
            arms.push(TacArm {
                pat,
                body,
                span: aspan,
            });
        }
        Ok(Tactic {
            name: Ident::new(&t.name, nspan),
            options,
            args,
            arms,
            span,
        })
    }
}

/// Splits `a, b[c, d], e` at top-level commas.
fn split_top(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut cur = String::new();
    for c in s.chars() {
        match c {
            '[' | '(' => {
                depth += 1;
                cur.push(c);
            }
            ']' | ')' => {
                depth = depth.saturating_sub(1);
                cur.push(c);
            }
            ',' | ';' if depth == 0 => {
                out.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}
