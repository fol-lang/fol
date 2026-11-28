//! An s-expression authoring syntax for pre-syntax, used by the prelude and
//! the test corpora. It is not FOL source: the parser produces [`crate::pre`]
//! directly, and this reader exists so the corpora are readable files.
//!
//! ```text
//! module  := decl*                         ; `;` starts a comment
//! decl    := (typ NAME (GEN*) ent CTOR*)   CTOR := (con NAME PARAM*)
//!          | (typ NAME (GEN*) rec PARAM*)
//!          | (fun NAME (GEN*) (PARAM*) TERM TERM OPT*)      OPT := (:dec TERM)
//!          | (log NAME (GEN*) (PARAM*) (LABEL TERM)*)
//!          | (thm NAME (GEN*) (PARAM*) TERM OPT* TACTIC*)   OPT := :axm :smp :exp (:lim N)
//! GEN     := NAME | (NAME BOUND*)          PARAM := (NAME TERM)
//! TERM    := NUM | true | false | "str" | prp | _ | PATH
//!          | (OP TERM TERM)                OP := + - * / % == != < <= > >= xor <->
//!          | (and TERM+) | (or TERM+) | (-> TERM+) | (not TERM) | (neg TERM)
//!          | (all (PARAM+) TERM) | (exi (PARAM+) TERM)
//!          | (when TERM (is PAT TERM)* (* TERM)?) | (if TERM TERM TERM)
//!          | (seq TERM*) | (. TERM NAME) | (: TERM TERM) | (fn (PARAM+) TERM)
//!          | (@ TERM TERM+)                explicit generic arguments, `f[T]`
//!          | (TERM TERM*)                  application `f(a, b)`
//! PAT     := _ | * | NUM | NAME | (PATH PAT*)
//! TACTIC  := (NAME TOPT* ARG* (is PAT TACTIC*)*)          TOPT := :flag | (:name TERM)
//! ARG     := TERM | (:= NAME TERM) | (:= NAME TERM TERM) | (:= NAME _ TERM)
//!          | (step TERM TACTIC*)
//! ```

use crate::pre::*;

#[derive(Clone, Debug, PartialEq)]
pub enum Sx {
    Atom(String, Span),
    Str(String, Span),
    List(Vec<Sx>, Span),
}

impl Sx {
    pub fn span(&self) -> Span {
        match self {
            Sx::Atom(_, s) | Sx::Str(_, s) | Sx::List(_, s) => *s,
        }
    }

    pub fn atom(&self) -> Option<&str> {
        match self {
            Sx::Atom(a, _) => Some(a),
            _ => None,
        }
    }

    pub fn list(&self) -> Option<&[Sx]> {
        match self {
            Sx::List(items, _) => Some(items),
            _ => None,
        }
    }

    fn head(&self) -> Option<&str> {
        self.list().and_then(|l| l.first()).and_then(Sx::atom)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextError {
    pub span: Span,
    pub message: String,
}

impl std::fmt::Display for TextError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}..{}: {}",
            self.span.start, self.span.end, self.message
        )
    }
}

type R<T> = Result<T, TextError>;

fn err<T>(span: Span, message: impl Into<String>) -> R<T> {
    Err(TextError {
        span,
        message: message.into(),
    })
}

/// Reads s-expressions with byte spans.
pub fn parse_sexps(text: &str) -> R<Vec<Sx>> {
    let bytes = text.as_bytes();
    let mut pos = 0usize;
    let mut stack: Vec<(Vec<Sx>, usize)> = vec![(Vec::new(), 0)];
    while pos < bytes.len() {
        let c = bytes[pos];
        if c == b';' {
            while pos < bytes.len() && bytes[pos] != b'\n' {
                pos += 1;
            }
        } else if c.is_ascii_whitespace() {
            pos += 1;
        } else if c == b'(' {
            stack.push((Vec::new(), pos));
            pos += 1;
        } else if c == b')' {
            let (items, start) = match stack.pop() {
                Some(top) if !stack.is_empty() => top,
                _ => return err(Span::new(pos as u32, pos as u32 + 1), "unbalanced ')'"),
            };
            let span = Span::new(start as u32, pos as u32 + 1);
            if let Some(parent) = stack.last_mut() {
                parent.0.push(Sx::List(items, span));
            }
            pos += 1;
        } else if c == b'"' {
            let start = pos;
            pos += 1;
            let mut s = String::new();
            while pos < bytes.len() && bytes[pos] != b'"' {
                s.push(bytes[pos] as char);
                pos += 1;
            }
            pos += 1;
            let span = Span::new(start as u32, pos as u32);
            if let Some(top) = stack.last_mut() {
                top.0.push(Sx::Str(s, span));
            }
        } else {
            let start = pos;
            while pos < bytes.len()
                && !bytes[pos].is_ascii_whitespace()
                && bytes[pos] != b'('
                && bytes[pos] != b')'
            {
                pos += 1;
            }
            let span = Span::new(start as u32, pos as u32);
            let atom = text[start..pos].to_string();
            if let Some(top) = stack.last_mut() {
                top.0.push(Sx::Atom(atom, span));
            }
        }
    }
    if stack.len() != 1 {
        let start = stack.last().map(|t| t.1).unwrap_or(0) as u32;
        return err(Span::new(start, start + 1), "unbalanced '('");
    }
    Ok(stack.pop().map(|t| t.0).unwrap_or_default())
}

/// Reads a whole module.
pub fn read_module(file: &str, text: &str) -> R<Module> {
    let forms = parse_sexps(text)?;
    let mut module = Module {
        namespace: Vec::new(),
        file: file.to_string(),
        decls: Vec::new(),
    };
    for f in &forms {
        if f.head() == Some("namespace") {
            let items = f.list().unwrap_or(&[]);
            module.namespace = items[1..]
                .iter()
                .filter_map(|s| s.atom().map(str::to_string))
                .collect();
            continue;
        }
        module.decls.push(read_decl(f)?);
    }
    Ok(module)
}

fn ident(sx: &Sx) -> R<Ident> {
    match sx {
        Sx::Atom(a, s) => Ok(Ident::new(a, *s)),
        _ => err(sx.span(), "name expected"),
    }
}

fn list_of(sx: &Sx) -> R<&[Sx]> {
    sx.list().ok_or_else(|| TextError {
        span: sx.span(),
        message: "list expected".into(),
    })
}

fn generics(sx: &Sx) -> R<Vec<Generic>> {
    list_of(sx)?
        .iter()
        .map(|g| match g {
            Sx::Atom(..) => Ok(Generic {
                name: ident(g)?,
                bounds: Vec::new(),
            }),
            Sx::List(items, _) if !items.is_empty() => Ok(Generic {
                name: ident(&items[0])?,
                bounds: items[1..]
                    .iter()
                    .map(|b| Ok(Path::parse(b.atom().unwrap_or(""), b.span())))
                    .collect::<R<Vec<_>>>()?,
            }),
            _ => err(g.span(), "generic parameter expected"),
        })
        .collect()
}

fn param(sx: &Sx) -> R<Param> {
    match sx.list() {
        Some([n, t]) => Ok(Param {
            name: ident(n)?,
            ty: term(t)?,
        }),
        _ => err(sx.span(), "parameter `(name type)` expected"),
    }
}

fn params(sx: &Sx) -> R<Vec<Param>> {
    list_of(sx)?.iter().map(param).collect()
}

pub fn read_decl(sx: &Sx) -> R<Decl> {
    let items = list_of(sx)?;
    let span = sx.span();
    let head = items.first().and_then(Sx::atom).unwrap_or("");
    let at = |i: usize| {
        items.get(i).ok_or_else(|| TextError {
            span,
            message: format!("`{head}` declaration is missing element {i}"),
        })
    };
    let kind = match head {
        "typ" => {
            let name = ident(at(1)?)?;
            let gens = generics(at(2)?)?;
            let body = match at(3)?.atom() {
                Some("ent") => {
                    let mut ctors = Vec::new();
                    for c in &items[4..] {
                        let ci = list_of(c)?;
                        if ci.first().and_then(Sx::atom) != Some("con") || ci.len() < 2 {
                            return err(c.span(), "`(con name fields...)` expected");
                        }
                        ctors.push(Ctor {
                            name: ident(&ci[1])?,
                            fields: ci[2..].iter().map(param).collect::<R<_>>()?,
                            span: c.span(),
                        });
                    }
                    TypeBody::Ent(ctors)
                }
                Some("rec") => TypeBody::Rec(items[4..].iter().map(param).collect::<R<_>>()?),
                _ => return err(at(3)?.span(), "`ent` or `rec` expected"),
            };
            DeclKind::Type(TypeDecl {
                name,
                generics: gens,
                body,
            })
        }
        "fun" => {
            let mut dec = None;
            for o in &items[6..] {
                match o.list() {
                    Some([k, v]) if k.atom() == Some(":dec") => dec = Some(term(v)?),
                    _ => return err(o.span(), "unknown `fun` option"),
                }
            }
            DeclKind::Fun(FunDecl {
                name: ident(at(1)?)?,
                generics: generics(at(2)?)?,
                params: params(at(3)?)?,
                ret: term(at(4)?)?,
                body: term(at(5)?)?,
                dec,
            })
        }
        "log" => {
            let mut clauses = Vec::new();
            for c in &items[4..] {
                match c.list() {
                    Some([l, p]) => clauses.push(Clause {
                        label: ident(l)?,
                        prop: term(p)?,
                        span: c.span(),
                    }),
                    _ => return err(c.span(), "clause `(label prop)` expected"),
                }
            }
            DeclKind::Log(LogDecl {
                name: ident(at(1)?)?,
                generics: generics(at(2)?)?,
                params: params(at(3)?)?,
                clauses,
            })
        }
        "thm" => {
            let mut opts = ThmOptions::default();
            let mut tactics = Vec::new();
            for o in &items[5..] {
                match o {
                    Sx::Atom(a, s) if a.starts_with(':') => match a.as_str() {
                        ":axm" => opts.axm = true,
                        ":smp" => opts.smp = true,
                        ":exp" => opts.exp = true,
                        _ => return err(*s, format!("unknown theorem option `{a}`")),
                    },
                    Sx::List(l, _) if l.first().and_then(Sx::atom) == Some(":lim") => {
                        let n = l
                            .get(1)
                            .and_then(Sx::atom)
                            .and_then(|a| a.parse().ok())
                            .ok_or_else(|| TextError {
                                span: o.span(),
                                message: "`(:lim N)` expects a number".into(),
                            })?;
                        opts.lim = Some(n);
                    }
                    _ => tactics.push(tactic(o)?),
                }
            }
            let proof = if opts.axm && tactics.is_empty() {
                None
            } else {
                let start = items[5..]
                    .first()
                    .map(|t| t.span().start)
                    .unwrap_or(span.end);
                Some(Proof {
                    tactics,
                    span: Span::new(start, span.end),
                })
            };
            DeclKind::Thm(ThmDecl {
                name: ident(at(1)?)?,
                opts,
                generics: generics(at(2)?)?,
                params: params(at(3)?)?,
                prop: term(at(4)?)?,
                proof,
            })
        }
        _ => return err(span, format!("unknown declaration form `{head}`")),
    };
    Ok(Decl { kind, span })
}

fn binop(head: &str) -> Option<BinOp> {
    Some(match head {
        "+" => BinOp::Add,
        "-" => BinOp::Sub,
        "*" => BinOp::Mul,
        "/" => BinOp::Div,
        "%" => BinOp::Mod,
        "==" => BinOp::Eq,
        "!=" => BinOp::Ne,
        "<" => BinOp::Lt,
        "<=" => BinOp::Le,
        ">" => BinOp::Gt,
        ">=" => BinOp::Ge,
        "and" => BinOp::And,
        "or" => BinOp::Or,
        "xor" => BinOp::Xor,
        "->" => BinOp::Imp,
        "<->" => BinOp::Iff,
        _ => return None,
    })
}

fn is_num(a: &str) -> bool {
    !a.is_empty() && a.bytes().all(|b| b.is_ascii_digit())
}

pub fn term(sx: &Sx) -> R<Term> {
    let span = sx.span();
    let kind = match sx {
        Sx::Str(s, _) => TermKind::Str(s.clone()),
        Sx::Atom(a, _) => match a.as_str() {
            "true" => TermKind::Bool(true),
            "false" => TermKind::Bool(false),
            "prp" => TermKind::Prp,
            "_" => TermKind::Hole,
            _ if is_num(a) => TermKind::Num(a.clone()),
            _ => TermKind::Name(Path::parse(a, span)),
        },
        Sx::List(items, _) => {
            let head = match items.first() {
                Some(h) => h,
                None => return err(span, "empty term"),
            };
            let rest = &items[1..];
            match head.atom() {
                Some(h) if binop(h).is_some() && rest.len() >= 2 => {
                    let op = binop(h).unwrap_or(BinOp::Add);
                    let terms: Vec<Term> = rest.iter().map(term).collect::<R<_>>()?;
                    return Ok(fold_binary(op, terms, span));
                }
                Some("not") if rest.len() == 1 => TermKind::Unary {
                    op: UnOp::Not,
                    operand: Box::new(term(&rest[0])?),
                },
                Some("neg") if rest.len() == 1 => TermKind::Unary {
                    op: UnOp::Neg,
                    operand: Box::new(term(&rest[0])?),
                },
                Some(q @ ("all" | "exi")) if rest.len() == 2 => TermKind::Quant {
                    quant: if q == "all" { Quant::All } else { Quant::Exi },
                    binders: params(&rest[0])?
                        .into_iter()
                        .map(|p| Binder {
                            name: p.name,
                            ty: p.ty,
                        })
                        .collect(),
                    body: Box::new(term(&rest[1])?),
                },
                Some("when") if !rest.is_empty() => {
                    let mut arms = Vec::new();
                    for a in &rest[1..] {
                        let ai = list_of(a)?;
                        match (ai.first().and_then(Sx::atom), ai.len()) {
                            (Some("is"), 3) => arms.push(WhenArm {
                                pat: pattern(&ai[1])?,
                                body: term(&ai[2])?,
                                span: a.span(),
                            }),
                            (Some("*"), 2) => arms.push(WhenArm {
                                pat: Pattern {
                                    kind: PatternKind::Default,
                                    span: ai[0].span(),
                                },
                                body: term(&ai[1])?,
                                span: a.span(),
                            }),
                            _ => return err(a.span(), "`(is pat body)` or `(* body)` expected"),
                        }
                    }
                    TermKind::When {
                        scrutinee: Box::new(term(&rest[0])?),
                        arms,
                    }
                }
                Some("if") if rest.len() == 3 => TermKind::If {
                    cond: Box::new(term(&rest[0])?),
                    then_: Box::new(term(&rest[1])?),
                    else_: Box::new(term(&rest[2])?),
                },
                Some("seq") => TermKind::Seq(rest.iter().map(term).collect::<R<_>>()?),
                Some(".") if rest.len() == 2 => TermKind::Field {
                    base: Box::new(term(&rest[0])?),
                    field: ident(&rest[1])?,
                },
                Some(":") if rest.len() == 2 => TermKind::Ascribe {
                    term: Box::new(term(&rest[0])?),
                    ty: Box::new(term(&rest[1])?),
                },
                Some("fn") if rest.len() == 2 => TermKind::Lambda {
                    binders: params(&rest[0])?
                        .into_iter()
                        .map(|p| Binder {
                            name: p.name,
                            ty: p.ty,
                        })
                        .collect(),
                    body: Box::new(term(&rest[1])?),
                },
                Some("@") if rest.len() >= 2 => TermKind::Inst {
                    func: Box::new(term(&rest[0])?),
                    args: rest[1..].iter().map(term).collect::<R<_>>()?,
                },
                _ => {
                    if rest.is_empty() {
                        return term(head);
                    }
                    TermKind::App {
                        func: Box::new(term(head)?),
                        args: rest.iter().map(term).collect::<R<_>>()?,
                    }
                }
            }
        }
    };
    Ok(Term { kind, span })
}

/// `(and a b c)` is `a and (b and c)`; `(-> a b c)` is `a -> (b -> c)`;
/// arithmetic folds to the left.
fn fold_binary(op: BinOp, mut terms: Vec<Term>, span: Span) -> Term {
    let right = matches!(op, BinOp::And | BinOp::Or | BinOp::Imp);
    if right {
        let mut acc = terms.pop().unwrap_or(Term::new(TermKind::Hole, span));
        while let Some(t) = terms.pop() {
            let s = Span::new(t.span.start, acc.span.end);
            acc = Term::new(
                TermKind::Binary {
                    op,
                    lhs: Box::new(t),
                    rhs: Box::new(acc),
                },
                s,
            );
        }
        acc.span = span;
        acc
    } else {
        let mut it = terms.into_iter();
        let mut acc = it.next().unwrap_or(Term::new(TermKind::Hole, span));
        for t in it {
            let s = Span::new(acc.span.start, t.span.end);
            acc = Term::new(
                TermKind::Binary {
                    op,
                    lhs: Box::new(acc),
                    rhs: Box::new(t),
                },
                s,
            );
        }
        acc.span = span;
        acc
    }
}

pub fn pattern(sx: &Sx) -> R<Pattern> {
    let span = sx.span();
    let kind = match sx {
        Sx::Atom(a, _) => match a.as_str() {
            "_" => PatternKind::Wild,
            "*" => PatternKind::Default,
            _ if is_num(a) => PatternKind::Num(a.clone()),
            _ => PatternKind::Name(Ident::new(a, span)),
        },
        Sx::List(items, _) if !items.is_empty() => {
            let head = items[0].atom().ok_or_else(|| TextError {
                span,
                message: "constructor name expected".into(),
            })?;
            PatternKind::Ctor {
                path: Path::parse(head, items[0].span()),
                args: items[1..].iter().map(pattern).collect::<R<_>>()?,
            }
        }
        _ => return err(span, "pattern expected"),
    };
    Ok(Pattern { kind, span })
}

pub fn tactic(sx: &Sx) -> R<Tactic> {
    let span = sx.span();
    let items = match sx {
        Sx::Atom(a, s) => {
            return Ok(Tactic {
                name: Ident::new(a, *s),
                options: Vec::new(),
                args: Vec::new(),
                arms: Vec::new(),
                span,
            })
        }
        _ => list_of(sx)?,
    };
    let name = ident(items.first().ok_or_else(|| TextError {
        span,
        message: "tactic expected".into(),
    })?)?;
    let mut t = Tactic {
        name,
        options: Vec::new(),
        args: Vec::new(),
        arms: Vec::new(),
        span,
    };
    for it in &items[1..] {
        match it {
            Sx::Atom(a, s) if a.starts_with(':') && a.len() > 1 && a != ":=" => {
                t.options.push(TacOption {
                    name: Ident::new(&a[1..], *s),
                    value: None,
                })
            }
            Sx::List(l, _) => {
                let h = l.first().and_then(Sx::atom).unwrap_or("");
                if h.starts_with(':') && h.len() > 1 && h != ":=" && l.len() == 2 {
                    t.options.push(TacOption {
                        name: Ident::new(&h[1..], l[0].span()),
                        value: Some(term(&l[1])?),
                    });
                } else if h == "is" && l.len() >= 2 {
                    t.arms.push(TacArm {
                        pat: pattern(&l[1])?,
                        body: l[2..].iter().map(tactic).collect::<R<_>>()?,
                        span: it.span(),
                    });
                } else if h == ":=" && (l.len() == 3 || l.len() == 4) {
                    let ty = match &l[2] {
                        Sx::Atom(a, _) if a == "_" && l.len() == 4 => None,
                        other => Some(term(other)?),
                    };
                    let (ty, value) = if l.len() == 4 {
                        (ty, Some(term(&l[3])?))
                    } else {
                        (ty, None)
                    };
                    t.args.push(TacArg {
                        kind: TacArgKind::Decl {
                            name: ident(&l[1])?,
                            ty,
                            value,
                        },
                        span: it.span(),
                    });
                } else if h == "step" && l.len() >= 2 {
                    t.args.push(TacArg {
                        kind: TacArgKind::Step {
                            rel: term(&l[1])?,
                            proof: l[2..].iter().map(tactic).collect::<R<_>>()?,
                        },
                        span: it.span(),
                    });
                } else {
                    t.args.push(TacArg {
                        kind: TacArgKind::Term(term(it)?),
                        span: it.span(),
                    });
                }
            }
            _ => t.args.push(TacArg {
                kind: TacArgKind::Term(term(it)?),
                span: it.span(),
            }),
        }
    }
    Ok(t)
}

/// Reads one term (test convenience).
pub fn read_term(text: &str) -> R<Term> {
    let forms = parse_sexps(text)?;
    match forms.as_slice() {
        [one] => term(one),
        _ => err(Span::default(), "exactly one term expected"),
    }
}
