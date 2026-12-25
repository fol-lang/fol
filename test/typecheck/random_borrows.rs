//! Writes routines out of random statements about borrows and follows them, so
//! that the text of every read and every read of a changed owner are known.

/// Decides which way the conditions of a routine go.
const FLAG: usize = 3;

struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % end
    }
}

#[derive(Clone, Copy)]
enum Slot {
    Plain(usize),
    View(usize),
    Left,
    Right,
}

const SLOTS: [Slot; 6] = [
    Slot::Plain(0),
    Slot::Plain(1),
    Slot::View(0),
    Slot::View(1),
    Slot::Left,
    Slot::Right,
];

#[derive(Clone, Copy)]
enum Source {
    Owner(usize),
    Slot(Slot),
    /// The first or the second value, as the flag is above the limit or not.
    Pick(usize, usize, Slot),
    /// The first item of the bag, or the item of an owner.
    First(usize),
}

enum Step {
    Show(Slot),
    ShowBag,
    Call,
    Change(usize, usize, usize),
    Set(Slot, Source),
    Aim(usize, Source),
    CopyView(usize),
    Push(Source, bool),
    /// Give a view to a routine that stores its item in the bag, or shows it.
    Hand(usize, bool),
    Empty,
    Hook(usize),
    When(usize, Vec<Step>, Vec<Step>),
    Repeat(usize, Vec<Step>),
    Leave(usize),
    Scope(usize, usize, Vec<Step>),
    Lend(usize, usize, Vec<Step>),
    ChangeLent(usize, usize),
    ShowLent(usize),
}

/// The state of an owner that a borrow has seen.
#[derive(Clone, Copy)]
struct Seen {
    owner: usize,
    age: usize,
}

struct Owner {
    age: usize,
    item: usize,
}

#[derive(Default)]
struct Run {
    owners: Vec<Owner>,
    plain: Vec<Seen>,
    views: Vec<Seen>,
    pair: Vec<Seen>,
    bag: Vec<Seen>,
    hook: Vec<Seen>,
    lent: Vec<Seen>,
    text: String,
    stale: bool,
}

pub struct Sample {
    pub source: String,
    /// The statement that runs the routine; `flag` has to be 3.
    pub call: String,
    /// What the routine prints.
    pub text: String,
    /// Whether it reads through a borrow whose owner has changed or is gone.
    pub stale: bool,
}

/// The declarations the routines use. Only a program that is run needs the
/// standard library.
pub fn declarations(run: bool) -> String {
    let (import, name, print) = if run {
        (
            "use std: pkg = {\"std\"};",
            "\"<item number \" + std::fmt::int_to_str(n) + \">\"",
            "std::io::echo_str(item.name);",
        )
    } else {
        ("", "\"item\"", "var n: int = item.value;")
    };
    format!(
        "{import}
typ Item: rec = {{ name: str, value: int }};
typ View: rec = {{ item: Item[bor], tag: int }};
typ Pair: rec = {{ left: Item[bor], right: Item[bor] }};
typ Bag: rec = {{ items: vec[Item[bor]] }};
typ Writer: rec = {{ item: Item[mut, bor] }};
typ Host: rec = {{ hook: {{pro(): int}}, n: int }};
fun[] make(n: int): Item = {{ return {{ name = {name}, value = n }}; }};
pro[] show(item: Item[bor]): non = {{ {print} }};
pro[] show_all(bag: Bag[bor]): non = {{ loop(item in bag.items) {{ show(item); }}; }};
fun[] wrap(item: Item[bor]): View = {{ return {{ item = item, tag = 1 }}; }};
fun[] pick(one: bol, x: Item[bor], y: Item[bor]): Item[bor] = {{ if (one) {{ return x; }} else {{}}; return y; }};
fun[] first(bag: Bag[bor], other: Item[bor]): Item[bor] = {{ if (.len(bag.items) > 0) {{ return bag.items[0]; }} else {{}}; return other; }};
pro[] change(item: Item[mut, bor], n: int): non = {{ item = make(n); }};
pro[] aim(view: View[mut, bor], item: Item[bor]): non = {{ view.item = item; }};
pro[] add(bag: Bag[mut, bor], item: Item[bor]): non = {{ bag.items.push(item); }};
pro[] keep(bag: Bag[mut, bor], view: View): non = {{ bag.items.push([bor]view.item); }};
pro[] look(bag: Bag[mut, bor], view: View): non = {{ show([bor]view.item); }};
pro[] hang(host: Host[mut, bor], item: Item[bor]): non = {{ host.hook = pro()[item[cln]]: int = {{ show(item); return 1; }}; }};
pro[] call(host: Host[bor]): non = {{ var h: {{pro(): int}} = host.hook; var n: int = h(); }};
"
    )
}

fn slot_text(slot: Slot) -> String {
    match slot {
        Slot::Plain(at) => format!("x{at}"),
        Slot::View(at) => format!("[bor]v{at}.item"),
        Slot::Left => "[bor]pair.left".into(),
        Slot::Right => "[bor]pair.right".into(),
    }
}

fn source_text(source: Source) -> String {
    match source {
        Source::Owner(owner) => format!("[bor]o{owner}"),
        Source::Slot(slot) => slot_text(slot),
        Source::Pick(limit, owner, slot) => {
            format!("pick(flag > {limit}, [bor]o{owner}, {})", slot_text(slot))
        }
        Source::First(owner) => format!("first([bor]bag, [bor]o{owner})"),
    }
}

struct Writer {
    random: Random,
    made: usize,
    /// The owners and lent borrows that can be named, and all owners so far.
    owners: Vec<usize>,
    lent: Vec<usize>,
    total: usize,
}

impl Writer {
    fn number(&mut self) -> usize {
        self.made += 1;
        self.made
    }

    fn owner(&mut self) -> usize {
        self.owners[self.random.below(self.owners.len())]
    }

    fn slot(&mut self) -> Slot {
        SLOTS[self.random.below(SLOTS.len())]
    }

    /// A value that can be an argument.
    fn plain(&mut self) -> Source {
        match self.random.below(3) {
            0 => Source::Slot(self.slot()),
            _ => Source::Owner(self.owner()),
        }
    }

    fn source(&mut self) -> Source {
        match self.random.below(6) {
            0 => Source::Pick(self.random.below(6), self.owner(), self.slot()),
            1 => Source::First(self.owner()),
            _ => self.plain(),
        }
    }

    fn block(&mut self, depth: usize, looped: bool, most: usize) -> Vec<Step> {
        let count = 1 + self.random.below(most);
        (0..count).map(|_| self.step(depth, looped)).collect()
    }

    fn step(&mut self, depth: usize, looped: bool) -> Step {
        let limit = self.random.below(6);
        match self.random.below(32) {
            0..=4 => Step::Show(self.slot()),
            5 => Step::ShowBag,
            6 => Step::Call,
            7..=11 => Step::Change(self.owner(), self.number(), self.random.below(3)),
            12..=16 => Step::Set(self.slot(), self.source()),
            17 => Step::Aim(self.random.below(2), self.plain()),
            18 => Step::CopyView(self.random.below(2)),
            19 | 20 => Step::Push(self.plain(), limit > 2),
            21 => Step::Empty,
            22 => Step::Hook(self.random.below(2)),
            23 if looped => Step::Leave(limit),
            24 if !self.lent.is_empty() => Step::ShowLent(self.lent[0]),
            25 if !self.lent.is_empty() => Step::ChangeLent(self.lent[0], self.number()),
            26 if depth < 3 => {
                let ways = (
                    self.block(depth + 1, looped, 3),
                    self.block(depth + 1, looped, 3),
                );
                Step::When(limit, ways.0, ways.1)
            }
            27 if depth < 3 => Step::Repeat(self.number(), self.block(depth + 1, true, 4)),
            28 if depth < 3 => {
                let (owner, item) = (self.total, self.number());
                self.total += 1;
                self.owners.push(owner);
                let body = self.block(depth + 1, looped, 4);
                self.owners.pop();
                Step::Scope(owner, item, body)
            }
            29 if self.lent.is_empty() => {
                let (name, owner) = (self.number(), self.owner());
                self.lent.push(name);
                let body = self.block(depth + 1, looped, 4);
                self.lent.pop();
                Step::Lend(name, owner, body)
            }
            30 | 31 => Step::Hand(self.random.below(2), limit > 2),
            _ => Step::Set(self.slot(), Source::Owner(self.owner())),
        }
    }
}

fn step_text(step: &Step) -> String {
    match step {
        Step::Show(slot) => format!("show({});", slot_text(*slot)),
        Step::ShowBag => "show_all([bor]bag);".into(),
        Step::Call => "call([bor]host);".into(),
        Step::Change(owner, item, 0) => format!("change([mut, bor]o{owner}, {item});"),
        Step::Change(owner, item, 1) => {
            let next = format!("var n{item}: Item = [mov]o{owner};");
            format!("{next} o{owner} = make({item});")
        }
        Step::Change(owner, item, _) => format!("o{owner} = make({item});"),
        Step::Set(Slot::View(at), source) if at % 2 == 0 => match source {
            Source::Pick(..) | Source::First(_) => {
                format!("v{at}.item = {};", source_text(*source))
            }
            _ => format!("v{at} = wrap({});", source_text(*source)),
        },
        Step::Set(slot, source) => {
            let place = slot_text(*slot);
            let place = place.trim_start_matches("[bor]");
            format!("{place} = {};", source_text(*source))
        }
        Step::Aim(at, source) => format!("aim([mut, bor]v{at}, {});", source_text(*source)),
        Step::CopyView(at) => format!("v{at} = v{};", 1 - at),
        Step::Push(source, true) => format!("add([mut, bor]bag, {});", source_text(*source)),
        Step::Push(source, false) => format!("bag.items.push({});", source_text(*source)),
        Step::Hand(at, true) => format!("keep([mut, bor]bag, v{at});"),
        Step::Hand(at, false) => format!("look([mut, bor]bag, v{at});"),
        Step::Empty => "bag.items = {};".into(),
        Step::Hook(at) => format!("hang([mut, bor]host, x{at});"),
        Step::When(limit, one, two) => {
            let (one, two) = (block_text(one), block_text(two));
            format!("if (flag > {limit}) {{\n{one}}} else {{\n{two}}};")
        }
        Step::Repeat(name, body) => {
            let body = block_text(body);
            let count = format!("var[mut] i{name}: int = 0;");
            format!("{count}\nloop(i{name} < 2) {{\ni{name} = i{name} + 1;\n{body}}};")
        }
        Step::Leave(limit) => format!("if (flag > {limit}) {{ break; }} else {{}};"),
        Step::Scope(owner, item, body) => {
            let body = block_text(body);
            format!("{{\nvar[mut] o{owner}: Item = make({item});\n{body}}};")
        }
        Step::Lend(name, owner, body) => {
            let body = block_text(body);
            let lent = format!("var[mut] w{name}: Writer = {{ item = [mut, bor]o{owner} }};");
            format!("{{\n{lent}\n{body}}};")
        }
        Step::ChangeLent(name, item) => format!("change([mut, bor]w{name}.item, {item});"),
        Step::ShowLent(name) => format!("show([bor]w{name}.item);"),
    }
}

fn block_text(steps: &[Step]) -> String {
    steps.iter().map(|step| step_text(step) + "\n").collect()
}

impl Run {
    fn borrow(&self, owner: usize) -> Seen {
        let age = self.owners[owner].age;
        Seen { owner, age }
    }

    fn slot(&mut self, slot: Slot) -> &mut Seen {
        match slot {
            Slot::Plain(at) => &mut self.plain[at],
            Slot::View(at) => &mut self.views[at],
            Slot::Left => &mut self.pair[0],
            Slot::Right => &mut self.pair[1],
        }
    }

    fn source(&mut self, source: Source) -> Seen {
        match source {
            Source::Owner(owner) => self.borrow(owner),
            Source::Slot(slot) => *self.slot(slot),
            Source::Pick(limit, owner, _) if FLAG > limit => self.borrow(owner),
            Source::Pick(_, _, slot) => *self.slot(slot),
            Source::First(owner) => {
                let first = self.bag.first().copied();
                first.unwrap_or_else(|| self.borrow(owner))
            }
        }
    }

    fn show(&mut self, seen: Seen) {
        let owner = &self.owners[seen.owner];
        self.stale |= owner.age != seen.age;
        self.text += &format!("<item number {}>\n", owner.item);
    }

    fn change(&mut self, owner: usize, item: usize) {
        self.owners[owner].age += 1;
        self.owners[owner].item = item;
    }

    /// Follow the steps; tells whether they leave the loop around them.
    fn block(&mut self, steps: &[Step]) -> bool {
        steps.iter().any(|step| self.step(step))
    }

    fn step(&mut self, step: &Step) -> bool {
        match step {
            Step::Show(slot) => {
                let seen = *self.slot(*slot);
                self.show(seen);
            }
            Step::ShowBag => self
                .bag
                .clone()
                .into_iter()
                .for_each(|seen| self.show(seen)),
            Step::Call => self
                .hook
                .clone()
                .into_iter()
                .for_each(|seen| self.show(seen)),
            Step::Change(owner, item, _) => self.change(*owner, *item),
            Step::Set(slot, source) => *self.slot(*slot) = self.source(*source),
            Step::Aim(at, source) => self.views[*at] = self.source(*source),
            Step::CopyView(at) => self.views[*at] = self.views[1 - at],
            Step::Push(source, _) => {
                let seen = self.source(*source);
                self.bag.push(seen);
            }
            Step::Hand(at, true) => self.bag.push(self.views[*at]),
            Step::Hand(at, false) => self.show(self.views[*at]),
            Step::Empty => self.bag.clear(),
            Step::Hook(at) => self.hook = vec![self.plain[*at]],
            Step::When(limit, one, two) => {
                return self.block(if FLAG > *limit { one } else { two });
            }
            Step::Repeat(_, body) => {
                let _ = self.block(body) || self.block(body);
            }
            Step::Leave(limit) => return FLAG > *limit,
            Step::Scope(owner, item, body) => {
                while self.owners.len() <= *owner {
                    self.owners.push(Owner { age: 0, item: 0 });
                }
                self.change(*owner, *item);
                let left = self.block(body);
                self.change(*owner, 0);
                return left;
            }
            Step::Lend(_, owner, body) => {
                let seen = self.borrow(*owner);
                self.lent.push(seen);
                let left = self.block(body);
                self.lent.pop();
                return left;
            }
            Step::ChangeLent(_, item) => {
                let seen = self.lent[0];
                self.stale |= self.owners[seen.owner].age != seen.age;
                self.change(seen.owner, *item);
                self.lent[0] = self.borrow(seen.owner);
            }
            Step::ShowLent(_) => self.show(self.lent[0]),
        }
        false
    }
}

/// The routine `run<seed>(flag: int)`.
pub fn sample(seed: u64) -> Sample {
    let mut writer = Writer {
        random: Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
        made: 10,
        owners: vec![0, 1, 2],
        lent: Vec::new(),
        total: 3,
    };
    let steps: Vec<Step> = (0..8).map(|_| writer.step(0, false)).collect();
    let mut run = Run::default();
    run.owners.extend((0..3).map(|item| Owner { age: 0, item }));
    let start = |owner| Seen { owner, age: 0 };
    run.plain = vec![start(0), start(1)];
    run.views = vec![start(1), start(2)];
    run.pair = vec![start(0), start(2)];
    run.hook = vec![start(0)];
    run.block(&steps);
    let source = format!(
        "pro[] run{seed}(flag: int): non = {{
var[mut] o0: Item = make(0);
var[mut] o1: Item = make(1);
var[mut] o2: Item = make(2);
var[mut] x0: Item[bor] = [bor]o0;
var[mut] x1: Item[bor] = [bor]o1;
var[mut] v0: View = wrap([bor]o1);
var[mut] v1: View = wrap([bor]o2);
var[mut] pair: Pair = {{ left = [bor]o0, right = [bor]o2 }};
var[mut] bag: Bag = {{ items = {{}} }};
var[mut] host: Host = {{ hook = pro()[x0[cln]]: int = {{ show(x0); return 1; }}, n = 1 }};
{}}};
",
        block_text(&steps)
    );
    Sample {
        source,
        call: format!("run{seed}(flag);\n"),
        text: run.text,
        stale: run.stale,
    }
}
