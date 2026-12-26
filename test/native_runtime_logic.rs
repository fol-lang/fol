//! Tests of the runtime's relations, indexes and one-time caches against models
//! that keep sorted rows in a `Vec`.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

#[macro_use]
#[path = "native_runtime_common/mod.rs"]
mod common;

use common::{assert_no_leak, child_outcome, contained, run_child_case, Case, Rng, Visit};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};

type Cmp = extern "C" fn(*const u8, *const u8) -> i32;
type Init = extern "C" fn() -> *mut u8;

api! {
    bucket_get_at = fol_rt_rel_bucket_get_at(*const u8, i64, u64, *mut u8);
    index_clear = fol_rt_rel_index_clear(*mut u8);
    index_contains = fol_rt_rel_index_contains(*mut u8, *const u8) -> u8;
    index_drop = fol_rt_rel_index_drop(*mut u8);
    index_insert = fol_rt_rel_index_insert(*mut u8, *const u8, *const u8);
    index_lookup = fol_rt_rel_index_lookup(*mut u8, *const u8, *mut i64) -> *const u8;
    index_new = fol_rt_rel_index_new(u64, u64, Option<Cmp>, u64, u64) -> *mut u8;
    index_new_i64_key = fol_rt_rel_index_new_i64_key(u64, u64) -> *mut u8;
    rel_add = fol_rt_rel_add(*mut u8, *const u8) -> u8;
    rel_clone = fol_rt_rel_clone(*mut u8) -> *mut u8;
    rel_cmp = fol_rt_rel_cmp(*mut u8, *mut u8) -> i32;
    rel_drop = fol_rt_rel_drop(*mut u8);
    rel_eq = fol_rt_rel_eq(*mut u8, *mut u8) -> u8;
    rel_get_at = fol_rt_rel_get_at(*mut u8, i64, *mut u8);
    rel_has = fol_rt_rel_has(*mut u8, *const u8) -> u8;
    rel_is_empty = fol_rt_rel_is_empty(*mut u8) -> u8;
    rel_len = fol_rt_rel_len(*mut u8) -> i64;
    rel_new = fol_rt_rel_new(u64, u64, Option<Cmp>) -> *mut u8;
    rel_new_i64_pair = fol_rt_rel_new_i64_pair() -> *mut u8;
    rel_remove = fol_rt_rel_remove(*mut u8, *const u8) -> u8;
    [unmodelled]
    attempt = fol_rt_logic_attempt(Visit, *mut u8) -> u8;
    once = fol_rt_logic_once_get_or_init(*mut u8, Init) -> *mut u8;
    panic_div_zero = fol_rt_panic_div_zero() -> !;
}

/// Relations and indexes as vectors kept in order.
mod model {
    use super::{Cmp, Row};
    use std::cmp::Ordering;

    #[derive(Clone, Copy)]
    enum Order {
        Pair,
        Bytes,
        By(Cmp),
    }

    #[derive(Clone)]
    pub struct Relation {
        size: usize,
        align: u64,
        order: Order,
        rows: Vec<Row>,
    }

    struct Index {
        size: usize,
        order: Order,
        row_size: usize,
        buckets: Vec<(Row, Vec<Row>)>,
    }

    fn load(from: *const u8, size: usize) -> Row {
        let mut row = Row([0; 8]);
        if size > 0 {
            unsafe { from.copy_to(row.mut_ptr(), size) };
        }
        row
    }

    fn store(row: &Row, out: *mut u8, size: usize) {
        if !out.is_null() {
            unsafe { row.ptr().copy_to(out, size) };
        }
    }

    impl Order {
        fn compare(self, size: usize, a: &Row, b: &Row) -> Ordering {
            let bytes = |row: &Row| row.0.map(u64::to_ne_bytes).concat()[..size].to_vec();
            let pair = |row: &Row| [row.0[0] as i64, row.0[1] as i64];
            match self {
                Order::Pair => pair(a).cmp(&pair(b)),
                Order::Bytes => bytes(a).cmp(&bytes(b)),
                Order::By(cmp) => cmp(a.ptr(), b.ptr()).cmp(&0),
            }
        }
    }

    impl Relation {
        /// Relations of different layouts are ordered by layout, pairs last.
        fn layout(&self) -> (bool, usize, u64, Option<usize>) {
            let cmp = match self.order {
                Order::By(cmp) => Some(cmp as usize),
                _ => None,
            };
            (
                matches!(self.order, Order::Pair),
                self.size,
                self.align,
                cmp,
            )
        }

        fn find(&self, row: *const u8) -> (Row, Result<usize, usize>) {
            let row = load(row, self.size);
            let compare = |known: &Row| self.order.compare(self.size, known, &row);
            (row, self.rows.binary_search_by(compare))
        }

        fn compare(&self, other: &Self) -> Ordering {
            let rows = self.rows.iter().zip(&other.rows);
            let differing = rows
                .map(|(a, b)| self.order.compare(self.size, a, b))
                .find(|order| order.is_ne());
            self.layout()
                .cmp(&other.layout())
                .then(differing.unwrap_or(self.rows.len().cmp(&other.rows.len())))
        }
    }

    fn relation<'a>(rel: *mut u8) -> Option<&'a mut Relation> {
        unsafe { rel.cast::<Relation>().as_mut() }
    }

    fn index<'a>(index: *mut u8) -> Option<&'a mut Index> {
        unsafe { index.cast::<Index>().as_mut() }
    }

    fn leak<T>(value: T) -> *mut u8 {
        Box::into_raw(Box::new(value)).cast()
    }

    fn order(cmp: Option<Cmp>) -> Order {
        cmp.map_or(Order::Bytes, Order::By)
    }

    pub extern "C" fn fol_rt_rel_new(size: u64, align: u64, cmp: Option<Cmp>) -> *mut u8 {
        leak(Relation {
            size: size as usize,
            align,
            order: order(cmp),
            rows: Vec::new(),
        })
    }

    pub extern "C" fn fol_rt_rel_new_i64_pair() -> *mut u8 {
        leak(Relation {
            size: 16,
            align: 8,
            order: Order::Pair,
            rows: Vec::new(),
        })
    }

    pub extern "C" fn fol_rt_rel_clone(rel: *mut u8) -> *mut u8 {
        relation(rel).map_or(std::ptr::null_mut(), |rel| leak(rel.clone()))
    }

    pub extern "C" fn fol_rt_rel_drop(rel: *mut u8) {
        if !rel.is_null() {
            drop(unsafe { Box::from_raw(rel.cast::<Relation>()) });
        }
    }

    pub extern "C" fn fol_rt_rel_add(rel: *mut u8, row: *const u8) -> u8 {
        let Some(rel) = relation(rel) else { return 0 };
        let (row, place) = rel.find(row);
        u8::from(place.map_err(|at| rel.rows.insert(at, row)).is_err())
    }

    pub extern "C" fn fol_rt_rel_remove(rel: *mut u8, row: *const u8) -> u8 {
        let Some(rel) = relation(rel) else { return 0 };
        u8::from(rel.find(row).1.map(|at| rel.rows.remove(at)).is_ok())
    }

    pub extern "C" fn fol_rt_rel_has(rel: *mut u8, row: *const u8) -> u8 {
        u8::from(relation(rel).is_some_and(|rel| rel.find(row).1.is_ok()))
    }

    pub extern "C" fn fol_rt_rel_len(rel: *mut u8) -> i64 {
        relation(rel).map_or(0, |rel| rel.rows.len() as i64)
    }

    pub extern "C" fn fol_rt_rel_is_empty(rel: *mut u8) -> u8 {
        u8::from(relation(rel).is_none_or(|rel| rel.rows.is_empty()))
    }

    pub extern "C" fn fol_rt_rel_get_at(rel: *mut u8, at: i64, out: *mut u8) {
        let rel = relation(rel).unwrap();
        store(&rel.rows[at as usize], out, rel.size);
    }

    pub extern "C" fn fol_rt_rel_cmp(a: *mut u8, b: *mut u8) -> i32 {
        match (relation(a), relation(b)) {
            (Some(a), Some(b)) => a.compare(b) as i32,
            (a, b) => a.is_some().cmp(&b.is_some()) as i32,
        }
    }

    pub extern "C" fn fol_rt_rel_eq(a: *mut u8, b: *mut u8) -> u8 {
        u8::from(fol_rt_rel_cmp(a, b) == 0)
    }

    pub extern "C" fn fol_rt_rel_index_new(
        size: u64,
        _align: u64,
        cmp: Option<Cmp>,
        row_size: u64,
        _row_align: u64,
    ) -> *mut u8 {
        leak(Index {
            size: size as usize,
            order: order(cmp),
            row_size: row_size as usize,
            buckets: Vec::new(),
        })
    }

    pub extern "C" fn fol_rt_rel_index_new_i64_key(row_size: u64, row_align: u64) -> *mut u8 {
        fol_rt_rel_index_new(8, 8, None, row_size, row_align)
    }

    impl Index {
        fn find(&self, key: *const u8) -> (Row, Result<usize, usize>) {
            let key = load(key, self.size);
            let compare = |known: &(Row, _)| self.order.compare(self.size, &known.0, &key);
            (key, self.buckets.binary_search_by(compare))
        }
    }

    pub extern "C" fn fol_rt_rel_index_insert(at: *mut u8, key: *const u8, row: *const u8) {
        let Some(index) = index(at) else { return };
        let row = load(row, index.row_size);
        match index.find(key) {
            (_, Ok(place)) => index.buckets[place].1.push(row),
            (key, Err(place)) => index.buckets.insert(place, (key, vec![row])),
        }
    }

    pub extern "C" fn fol_rt_rel_index_contains(at: *mut u8, key: *const u8) -> u8 {
        u8::from(index(at).is_some_and(|index| index.find(key).1.is_ok()))
    }

    pub extern "C" fn fol_rt_rel_index_lookup(
        at: *mut u8,
        key: *const u8,
        len: *mut i64,
    ) -> *const u8 {
        let found = index(at).and_then(|index| {
            let place = index.find(key).1.ok()?;
            Some(&index.buckets[place].1)
        });
        if let Some(len) = unsafe { len.as_mut() } {
            *len = found.map_or(0, |rows| rows.len() as i64);
        }
        found.map_or(std::ptr::null(), |rows| std::ptr::from_ref(rows).cast())
    }

    pub extern "C" fn fol_rt_rel_bucket_get_at(
        bucket: *const u8,
        at: i64,
        size: u64,
        out: *mut u8,
    ) {
        let rows = unsafe { &*bucket.cast::<Vec<Row>>() };
        store(&rows[at as usize], out, size as usize);
    }

    pub extern "C" fn fol_rt_rel_index_clear(at: *mut u8) {
        if let Some(index) = index(at) {
            index.buckets.clear();
        }
    }

    pub extern "C" fn fol_rt_rel_index_drop(at: *mut u8) {
        if !at.is_null() {
            drop(unsafe { Box::from_raw(at.cast::<Index>()) });
        }
    }
}

#[repr(C, align(64))]
#[derive(Clone, Copy, PartialEq, Debug)]
struct Row([u64; 8]);

impl Row {
    const BLANK: Row = Row([0xa5a5_a5a5_a5a5_a5a5; 8]);

    /// A row with a small first word, a signed second one and derived others.
    fn pick(rng: &mut Rng, spread: u64) -> Self {
        let first = rng.below(spread);
        let second = (rng.below(5) as i64 - 2) as u64;
        Self([first, second, first % 3, second, 1, 2, 3, 4])
    }

    fn ptr(&self) -> *const u8 {
        self.0.as_ptr().cast()
    }

    fn mut_ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr().cast()
    }
}

fn first_word(row: *const u8) -> u64 {
    unsafe { row.cast::<u64>().read() }
}

/// Orders rows by their first word, largest first; other words are ignored.
extern "C" fn descending(a: *const u8, b: *const u8) -> i32 {
    first_word(b).cmp(&first_word(a)) as i32 * 1000
}

extern "C" fn ascending(a: *const u8, b: *const u8) -> i32 {
    first_word(a).cmp(&first_word(b)) as i32
}

/// The kinds of relation compared: an i64 pair, or a row layout and comparator.
const SHAPES: [Option<(u64, u64, Option<Cmp>)>; 8] = [
    None,
    Some((16, 8, None)),
    Some((16, 8, Some(descending))),
    Some((8, 8, Some(ascending))),
    Some((1, 1, None)),
    Some((64, 64, None)),
    Some((24, 8, Some(descending))),
    Some((0, 1, None)),
];

fn create(api: &Api, shape: usize) -> *mut u8 {
    match SHAPES[shape] {
        None => (api.rel_new_i64_pair)(),
        Some((size, align, cmp)) => (api.rel_new)(size, align, cmp),
    }
}

fn rows(api: &Api, rel: *mut u8) -> Vec<Row> {
    (0..(api.rel_len)(rel))
        .map(|index| {
            let mut row = Row::BLANK;
            (api.rel_get_at)(rel, index, row.mut_ptr());
            row
        })
        .collect()
}

#[test]
fn relations_match_on_random_operations() {
    for shape in 0..SHAPES.len() {
        for (round, spread) in [4, 40, 3000].into_iter().enumerate() {
            let mut rng = Rng((shape * 10 + round) as u64);
            let mut rels = [null_mut(); 2];
            both(|api, side| rels[side] = create(api, shape));
            for step in 0..6000 {
                let row = Row::pick(&mut rng, spread);
                match rng.below(if step < 3000 { 5 } else { 9 }) {
                    0..=3 => both(|api, side| (api.rel_add)(rels[side], row.ptr())),
                    4 => both(|api, side| (api.rel_has)(rels[side], row.ptr())),
                    _ => both(|api, side| (api.rel_remove)(rels[side], row.ptr())),
                };
                both(|api, side| ((api.rel_len)(rels[side]), (api.rel_is_empty)(rels[side])));
                if step % 500 == 0 {
                    both(|api, side| rows(api, rels[side]));
                }
            }
            // A clone holds the same rows and changes on its own.
            both(|api, side| {
                let rel = rels[side];
                let copy = (api.rel_clone)(rel);
                let mut seen = vec![(api.rel_eq)(rel, copy), (api.rel_cmp)(rel, copy) as u8];
                let row = Row([7777, 1, 0, 1, 1, 2, 3, 4]);
                (api.rel_add)(copy, row.ptr());
                seen.extend([(api.rel_eq)(rel, copy), (api.rel_cmp)(rel, copy) as u8]);
                let listed = (rows(api, rel), rows(api, copy));
                (api.rel_drop)(copy);
                (api.rel_drop)(rel);
                (seen, listed)
            });
        }
    }
}

/// Every pair of small relations over all shapes compares alike.
#[test]
fn relation_comparisons_match() {
    let mut rng = Rng(77);
    let mut pools = [Vec::new(), Vec::new()];
    for number in 0..220 {
        let shape = number % SHAPES.len();
        let content: Vec<Row> = (0..rng.below(5)).map(|_| Row::pick(&mut rng, 3)).collect();
        both(|api, side| {
            let rel = create(api, shape);
            for row in &content {
                (api.rel_add)(rel, row.ptr());
            }
            pools[side].push(rel);
        });
    }
    // Two long relations that part in a late row, and a prefix of one.
    for (count, last) in [(3000, 9000), (3000, 9001), (2999, 0)] {
        both(|api, side| {
            let rel = create(api, 1);
            for first in 0..count {
                let first = if first == 2999 { last } else { first };
                (api.rel_add)(rel, Row([first, 0, 0, 0, 0, 0, 0, 0]).ptr());
            }
            pools[side].push(rel);
        });
    }
    both(|_, side| pools[side].push(null_mut()));
    let mut unequal = 0;
    for left in 0..pools[0].len() {
        for right in 0..pools[0].len() {
            let (equal, order) = both(|api, side| {
                let (a, b) = (pools[side][left], pools[side][right]);
                ((api.rel_eq)(a, b), (api.rel_cmp)(a, b))
            });
            assert_eq!(equal == 1, order == 0);
            unequal += u32::from(equal == 0);
        }
    }
    assert!(unequal > 1000);
    both(|api, side| pools[side].iter().for_each(|&rel| (api.rel_drop)(rel)));
}

#[test]
fn null_relations_and_indexes_match() {
    both(|api, _| {
        let row = Row::BLANK;
        let mut len = 5;
        let empty = (api.rel_new)(0, 1, None);
        let accepted = [
            (api.rel_add)(empty, null()),
            (api.rel_remove)(empty, null()),
        ];
        (api.rel_drop)(empty);
        (api.rel_drop)(null_mut());
        (api.index_insert)(null_mut(), null(), null());
        (api.index_clear)(null_mut());
        (api.index_drop)(null_mut());
        assert!((api.index_lookup)(null_mut(), row.ptr(), null_mut()).is_null());
        assert!((api.index_lookup)(null_mut(), row.ptr(), &mut len).is_null());
        (
            (api.rel_clone)(null_mut()).is_null(),
            (api.rel_add)(null_mut(), null()),
            (api.rel_remove)(null_mut(), null()),
            (api.rel_is_empty)(null_mut()),
            (api.index_contains)(null_mut(), null()),
            accepted,
            len,
        )
    });
}

/// The rows a key's bucket lists, in order.
fn bucket(api: &Api, index: *mut u8, key: &Row, row_size: u64) -> (i64, Vec<Row>) {
    let mut len = -1;
    let found = (api.index_lookup)(index, key.ptr(), &mut len);
    assert_eq!(found.is_null(), len == 0);
    assert_eq!(found, (api.index_lookup)(index, key.ptr(), null_mut()));
    let listed = (0..len)
        .map(|position| {
            let mut row = Row::BLANK;
            (api.bucket_get_at)(found, position, row_size, null_mut());
            (api.bucket_get_at)(found, position, row_size, row.mut_ptr());
            row
        })
        .collect();
    (len, listed)
}

#[test]
fn indexes_match_on_random_operations() {
    let keys: [Option<(u64, u64, Option<Cmp>)>; 5] = [
        None,
        Some((8, 8, Some(descending))),
        Some((16, 8, None)),
        Some((64, 64, Some(ascending))),
        Some((0, 1, None)),
    ];
    for (shape, key_shape) in keys.into_iter().enumerate() {
        for (row_size, row_align) in [(8, 8), (16, 8), (1, 1), (64, 64), (0, 1)] {
            let mut rng = Rng(shape as u64 * 100 + row_size);
            let mut indexes = [null_mut(); 2];
            both(|api, side| {
                indexes[side] = match key_shape {
                    None => (api.index_new_i64_key)(row_size, row_align),
                    Some((size, align, cmp)) => {
                        (api.index_new)(size, align, cmp, row_size, row_align)
                    }
                }
            });
            for round in 0..3 {
                for _ in 0..1500 {
                    let key = Row::pick(&mut rng, 300);
                    let row = Row::pick(&mut rng, 1 << 40);
                    both(|api, side| (api.index_insert)(indexes[side], key.ptr(), row.ptr()));
                    let probe = Row::pick(&mut rng, 400);
                    both(|api, side| {
                        let contains = (api.index_contains)(indexes[side], probe.ptr());
                        (contains, bucket(api, indexes[side], &probe, row_size))
                    });
                }
                if round == 1 {
                    both(|api, side| (api.index_clear)(indexes[side]));
                }
            }
            both(|api, side| (api.index_drop)(indexes[side]));
        }
    }
}

/// A bucket keeps its address while other keys are inserted.
#[test]
fn buckets_stay_in_place() {
    let api = &sides()[1];
    let index = (api.index_new_i64_key)(8, 8);
    let mut len = 0;
    let row = |first| Row([first, 0, 0, 0, 0, 0, 0, 0]);
    (api.index_insert)(index, row(500).ptr(), row(1).ptr());
    let found = (api.index_lookup)(index, row(500).ptr(), &mut len);
    for key in 0..1000 {
        (api.index_insert)(index, row(key).ptr(), row(key).ptr());
    }
    assert_eq!(found, (api.index_lookup)(index, row(500).ptr(), &mut len));
    let mut second = Row::BLANK;
    (api.bucket_get_at)(found, 1, 8, second.mut_ptr());
    assert_eq!((len, second.0[0]), (2, 500));
    (api.index_drop)(index);
}

#[test]
fn dropped_relations_and_indexes_are_freed() {
    let api = &sides()[1];
    assert_no_leak(3000, |round| {
        let rel = (api.rel_new)(64, 64, None);
        let index = (api.index_new_i64_key)(64, 64);
        for key in 0..500 {
            let row = Row([key, 0, 0, 0, 0, 0, 0, 0]);
            (api.rel_add)(rel, row.ptr());
            (api.index_insert)(index, row.ptr(), row.ptr());
        }
        (api.rel_drop)((api.rel_clone)(rel));
        (api.rel_drop)(rel);
        if round % 2 == 0 {
            (api.index_clear)(index);
        }
        (api.index_drop)(index);
    });
}

/// Containers built and dropped on many threads do not disturb each other.
#[test]
fn threads_build_relations_and_indexes() {
    std::thread::scope(|scope| {
        for thread in 0..8_u64 {
            scope.spawn(move || {
                let api = &sides()[1];
                let mut rng = Rng(thread);
                for round in 0..40 {
                    let rel = create(api, (round % 3) as usize);
                    let index = (api.index_new_i64_key)(64, 64);
                    let mut kept = std::collections::BTreeMap::<u64, Vec<Row>>::new();
                    for _ in 0..300 {
                        let row = Row::pick(&mut rng, 50);
                        (api.rel_add)(rel, row.ptr());
                        (api.index_insert)(index, row.ptr(), row.ptr());
                        kept.entry(row.0[0]).or_default().push(row);
                    }
                    for (key, expected) in &kept {
                        let probe = Row([*key; 8]);
                        assert_eq!(bucket(api, index, &probe, 64).1, *expected);
                    }
                    (api.rel_drop)(rel);
                    (api.index_drop)(index);
                }
            });
        }
    });
}

static CALLS: AtomicU64 = AtomicU64::new(0);

extern "C" fn counted() -> *mut u8 {
    std::thread::sleep(std::time::Duration::from_micros(200));
    (CALLS.fetch_add(1, Ordering::SeqCst) + 10) as *mut u8
}

extern "C" fn faulting() -> *mut u8 {
    (sides()[1].panic_div_zero)()
}

#[repr(C, align(16))]
struct Slot([AtomicU64; 2]);

impl Slot {
    const fn new() -> Self {
        Self([AtomicU64::new(0), AtomicU64::new(0)])
    }

    fn ptr(&self) -> *mut u8 {
        std::ptr::from_ref(self).cast_mut().cast()
    }

    fn words(&self) -> [u64; 2] {
        [0, 1].map(|word| self.0[word].load(Ordering::SeqCst))
    }
}

/// A slot is computed once however many threads ask for it.
#[test]
fn slots_initialize_once_across_threads() {
    let api = &sides()[1];
    for round in 0..100 {
        let slot = Slot::new();
        let barrier = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for thread in 0..8 {
                let (slot, barrier) = (&slot, &barrier);
                scope.spawn(move || {
                    barrier.wait();
                    let read = || (api.once)(slot.ptr(), counted) as u64;
                    // Half of the threads ask from inside an attempt.
                    let value = if thread % 2 == 0 {
                        read()
                    } else {
                        contained(api.attempt, read).unwrap()
                    };
                    assert_eq!(value, round + 10);
                });
            }
        });
        assert_eq!(slot.words(), [2, round + 10]);
        assert_eq!(CALLS.load(Ordering::SeqCst), round + 1);
    }
}

/// An initializer may ask for the value of another slot.
#[test]
fn slots_may_depend_on_each_other() {
    static INNER: Slot = Slot::new();
    static RUNS: AtomicU64 = AtomicU64::new(0);
    extern "C" fn seven() -> *mut u8 {
        RUNS.fetch_add(1, Ordering::SeqCst);
        7 as *mut u8
    }
    extern "C" fn multiple() -> *mut u8 {
        RUNS.fetch_add(1, Ordering::SeqCst);
        ((sides()[1].once)(INNER.ptr(), seven) as u64 * 6) as *mut u8
    }
    let api = &sides()[1];
    let outer = Slot::new();
    for _ in 0..3 {
        assert_eq!((api.once)(outer.ptr(), multiple) as u64, 42);
        assert_eq!((api.once)(INNER.ptr(), seven) as u64, 7);
    }
    assert_eq!(RUNS.load(Ordering::SeqCst), 2);
}

/// A failed initializer empties the slot, and the next request runs it again.
#[test]
fn a_failed_slot_can_be_initialized_again() {
    extern "C" fn seven() -> *mut u8 {
        7 as *mut u8
    }
    let api = &sides()[1];
    let slot = Slot::new();
    for _ in 0..50 {
        let caught = contained(api.attempt, || {
            let inner = contained(api.attempt, || (api.once)(slot.ptr(), faulting));
            assert!(inner.is_none());
            assert_eq!(slot.words(), [0, 0]);
            (api.once)(slot.ptr(), faulting)
        });
        assert!(caught.is_none());
    }
    let value = contained(api.attempt, || (api.once)(slot.ptr(), seven) as u64);
    let again = (api.once)(slot.ptr(), faulting) as u64;
    assert_eq!((value, again, slot.words()), (Some(7), 7, [2, 7]));
}

/// Threads racing on slots whose initializer sometimes fails all get a value.
#[test]
fn slots_survive_racing_failures() {
    static TRIES: AtomicU64 = AtomicU64::new(0);
    extern "C" fn flaky() -> *mut u8 {
        if TRIES.fetch_add(1, Ordering::SeqCst) % 3 != 2 {
            (sides()[1].panic_div_zero)();
        }
        42 as *mut u8
    }
    let api = &sides()[1];
    for _ in 0..100 {
        let slot = Slot::new();
        std::thread::scope(|scope| {
            for _ in 0..6 {
                scope.spawn(|| loop {
                    let read = || (api.once)(slot.ptr(), flaky) as u64;
                    if let Some(value) = contained(api.attempt, read) {
                        assert_eq!(value, 42);
                        break;
                    }
                });
            }
        });
        assert_eq!(slot.words(), [2, 42]);
    }
}

const FAULTS: &[Case<Api>] = &[
    ("add null", |api| {
        (api.rel_add)((api.rel_new_i64_pair)(), null());
    }),
    ("add null generic", |api| {
        (api.rel_add)((api.rel_new)(4, 4, None), null());
    }),
    ("remove null", |api| {
        (api.rel_remove)((api.rel_new_i64_pair)(), null());
    }),
    ("remove null generic", |api| {
        (api.rel_remove)((api.rel_new)(4, 4, None), null());
    }),
    ("relation size", |api| {
        (api.rel_new)(u64::MAX, 8, None);
    }),
    ("relation layout", |api| {
        (api.rel_new)(i64::MAX as u64, 8, None);
    }),
    ("relation alignment", |api| {
        (api.rel_new)(8, u64::MAX, None);
    }),
    ("index key alignment", |api| {
        (api.index_new)(8, u64::MAX, None, u64::MAX, 8);
    }),
    ("index row alignment", |api| {
        (api.index_new_i64_key)(8, u64::MAX);
    }),
    ("insert null key", |api| {
        (api.index_insert)((api.index_new_i64_key)(8, 8), null(), null());
    }),
    ("insert null key generic", |api| {
        (api.index_insert)((api.index_new)(4, 4, None, 8, 8), null(), null());
    }),
    ("insert null row", |api| {
        let index = (api.index_new_i64_key)(8, 8);
        (api.index_insert)(index, Row::BLANK.ptr(), null());
    }),
    ("insert null row generic", |api| {
        let index = (api.index_new)(0, 1, None, 8, 8);
        (api.index_insert)(index, null(), null());
    }),
    ("contains null key", |api| {
        (api.index_contains)((api.index_new_i64_key)(8, 8), null());
    }),
    ("lookup null key", |api| {
        (api.index_lookup)((api.index_new)(8, 8, None, 8, 8), null(), null_mut());
    }),
    ("null bucket", |api| {
        (api.bucket_get_at)(null(), 3, 8, null_mut());
    }),
    ("bucket bounds", |api| read_bucket(api, 1, 8)),
    ("bucket negative", |api| read_bucket(api, -1, 8)),
    ("bucket row size", |api| read_bucket(api, 0, 16)),
    ("null slot", |api| {
        (api.once)(null_mut(), counted);
    }),
    ("unaligned slot", |api| {
        let slot = Slot::new();
        (api.once)(slot.ptr().wrapping_add(4), counted);
    }),
    ("corrupted slot", |api| {
        let slot = Slot::new();
        slot.0[0].store(3, Ordering::SeqCst);
        (api.once)(slot.ptr(), counted);
    }),
];

fn read_bucket(api: &Api, position: i64, size: u64) {
    let index = (api.index_new_i64_key)(8, 8);
    let key = Row::BLANK;
    (api.index_insert)(index, key.ptr(), key.ptr());
    let found = (api.index_lookup)(index, key.ptr(), null_mut());
    (api.bucket_get_at)(found, position, size, null_mut());
}

#[test]
fn fault_child() {
    run_child_case(FAULTS);
}

#[test]
fn faults_match_in_subprocesses() {
    for (case, _) in FAULTS {
        let (signal, stderr) = child_outcome::<Api>("logic_faults", "fault_child", case);
        assert_eq!(signal, None, "{case}");
        assert!(stderr.contains("fol runtime fault: "), "{case}: {stderr}");
    }
}
