# Containers

Every routine on this page is pure: read-only container inputs take `[bor]` so
callers do not move or clone their collections just to inspect, search, or
transform them.

For in-place work, the container **methods** are the other half of the story —
`values.push(x)`, `values.pop()`, `values.sort()`, `values.swap(i, j)` — and
`cells[i] = v` assigns an element directly. See
[Container methods](../400_type/200_container.md#container-methods).

## `std::vecs` — ordering, search, and slicing

<!-- fol: fragment -->
```fol
fun[exp] sort(T: ord + clone)(values[bor]: vec[T]): vec[T]
fun[exp] sort_flt(values[bor]: vec[flt]): vec[flt]
fun[exp] sort_by(T: clone)(values[bor]: vec[T], cmp: {fun (a: T, b: T): int}): vec[T]
fun[exp] sort_by_key(T: clone, K: ord + clone)(values[bor]: vec[T], key: {fun (item: T): K}): vec[T]
fun[exp] reverse(T: clone)(values[bor]: vec[T]): vec[T]
fun[exp] is_sorted(T: ord + clone)(values[bor]: vec[T]): bol
fun[exp] index_of(T: ord + clone)(values[bor]: vec[T], needle: T): int
fun[exp] contains(T: ord + clone)(values[bor]: vec[T], needle: T): bol
fun[exp] binary_search(T: ord + clone)(values[bor]: vec[T], needle: T): int
fun[exp] min_of(T: ord + clone)(values[bor]: vec[T], fallback: T): T
fun[exp] max_of(T: ord + clone)(values[bor]: vec[T], fallback: T): T
fun[exp] fill(T: clone)(count: int, value: T): vec[T]
fun[exp] slice(T: clone)(values[bor]: vec[T], start: int, count: int): vec[T]
fun[exp] concat(T: clone)(left[bor]: vec[T], right[bor]: vec[T]): vec[T]
fun[exp] dedup_sorted(T: ord + clone)(values[bor]: vec[T]): vec[T]
fun[exp] sum_int(values[bor]: vec[int]): int
fun[exp] sum_flt(values[bor]: vec[flt]): flt
fun[exp] sum(T: clone, S: clone)(values[bor]: vec[T], zero: S, add: {fun (acc: S, item: T): S}): S
fun[exp] chunks(T: clone)(values[bor]: vec[T], size: int): vec[vec[T]]
fun[exp] windows(T: clone)(values[bor]: vec[T], size: int): vec[vec[T]]
fun[exp] range_int(start: int, stop: int): vec[int]
```

`sort` delegates to the native sort; `sort_by` and `sort_by_key` run a stable
merge sort over custom comparators or key extractors. `sort_flt` handles `flt`
with NaNs placed at the end.

`index_of` scans and `binary_search` bisects; both return `-1` when absent.
`chunks` partitions a vector into contiguous slices of length `size`; `windows`
yields sliding slices of length `size`.

```fol
var evens: vec[int] = std::vecs::range_int(0, 10);
var top: vec[int] = std::vecs::slice([bor]evens, 5, 99);
// top is 5 6 7 8 9 -- the count is clamped, not an error
```

## `std::sets` — typed growable sets

`Set[T]` keeps its elements sorted and unique. `Sorted` is private to the module, so
no other code can make a set or change one behind its back.
Membership is binary search; set algebra is a linear merge. `insert` and `remove`
take the set over and give it back, so `[mov]` lets them change it in place; to make
a set of many elements at once, use `from_vec`.

<!-- fol: fragment -->
```fol
typ[exp] Set(T): rec = { items: Sorted[T] };

fun[exp] empty(T)(): Set[T]
fun[exp] from_vec(T: ord + clone)(values[bor]: vec[T]): Set[T]
fun[exp] to_vec(T: clone)(set[bor]: Set[T]): vec[T]
fun[exp] len(T)(set[bor]: Set[T]): int
fun[exp] is_empty(T)(set[bor]: Set[T]): bol
fun[exp] contains(T: ord + clone)(set[bor]: Set[T], value: T): bol
fun[exp] insert(T: ord + clone)(set: Set[T], value: T): Set[T]
fun[exp] remove(T: ord + clone)(set: Set[T], value: T): Set[T]
fun[exp] union(T: ord + clone)(left[bor]: Set[T], right[bor]: Set[T]): Set[T]
fun[exp] intersect(T: ord + clone)(left[bor]: Set[T], right[bor]: Set[T]): Set[T]
fun[exp] difference(T: ord + clone)(left[bor]: Set[T], right[bor]: Set[T]): Set[T]
fun[exp] symmetric_difference(T: ord + clone)(left[bor]: Set[T], right[bor]: Set[T]): Set[T]
fun[exp] is_subset(T: ord + clone)(inner[bor]: Set[T], outer[bor]: Set[T]): bol
```

```fol
var low: vec[int] = std::vecs::range_int(0, 6);
var high: vec[int] = std::vecs::range_int(4, 10);
var low_set: std::sets::Set[int] = std::sets::from_vec([bor]low);
var high_set: std::sets::Set[int] = std::sets::from_vec([bor]high);
var shared: std::sets::Set[int] = std::sets::intersect([bor]low_set, [bor]high_set);
var[mut] grown: std::sets::Set[int] = std::sets::insert([mov]shared, 12);
```

## `std::maps` — map iteration and updates

Generic over both parameters. `K` needs `ord` because it is a map key; `V` needs
`ord` only where the routine compares values.

<!-- fol: fragment -->
```fol
typ[exp] Pair(K, V): rec = { key: K, value: V };

fun[exp] pairs(K: ord + clone, V: clone)(source[bor]: map[K, V]): vec[Pair[K, V]]
fun[exp] values_of(K: ord + clone, V: clone)(source[bor]: map[K, V]): vec[V]
fun[exp] get_or(K: ord + clone, V: clone)(source[bor]: map[K, V], key: K, fallback: V): V
fun[exp] has_key(K: ord + clone, V: clone)(source[bor]: map[K, V], key: K): bol
fun[exp] merge(K: ord + clone, V: clone)(left[bor]: map[K, V], right[bor]: map[K, V]): map[K, V]
fun[exp] update(K: ord + clone, V: clone)(source: map[K, V], key: K, default_val: V, step: {fun (current: V): V}): map[K, V]
fun[exp] filter(K: ord + clone, V: clone)(source[bor]: map[K, V], keep: {fun (key: K, value: V): bol}): map[K, V]
fun[exp] map_values(K: ord + clone, V: clone, U: clone)(source[bor]: map[K, V], step: {fun (value: V): U}): map[K, U]
fun[exp] invert(K: ord + clone, V: ord + clone)(source[bor]: map[K, V]): map[V, K]
fun[exp] keys_where(K: ord + clone, V: ord + clone)(source[bor]: map[K, V], least: V): vec[K]
fun[exp] bump(K: ord + clone)(source: map[K, int], key: K, amount: int): map[K, int]
fun[exp] tally(K: ord + clone)(items[bor]: vec[K]): map[K, int]
fun[exp] sum_values(K: ord + clone)(source[bor]: map[K, int]): int
```

```fol
var counts: map[str, int] = std::maps::tally([bor]words);
var more: map[str, int] = std::maps::bump(counts, "fol", 1);
```

`invert` needs `V: ord` because the values become keys; `merge` lets the right
side win on duplicate keys.

## `std::iter` — adapters over vectors

These take **routine values**, so the step is an ordinary FOL closure:

<!-- fol: fragment -->
```fol
typ[exp] ZipPair(A, B): rec = { left: A, right: B };
typ[exp] Indexed(T): rec = { index: int, value: T };
typ[exp] Partition(T): rec = { matched: vec[T], rest: vec[T] };

fun[exp] map_to(T: clone, U: clone)(values[bor]: vec[T], step: {fun (value: T): U}): vec[U]
fun[exp] filter(T: clone)(values[bor]: vec[T], keep: {fun (value: T): bol}): vec[T]
fun[exp] fold(T: clone, A: clone)(values[bor]: vec[T], start: A, step: {fun (carried: A, value: T): A}): A
fun[exp] any(T: clone)(values[bor]: vec[T], test: {fun (value: T): bol}): bol
fun[exp] every(T: clone)(values[bor]: vec[T], test: {fun (value: T): bol}): bol
fun[exp] position(T: clone)(values[bor]: vec[T], test: {fun (value: T): bol}): int
fun[exp] count_if(T: clone)(values[bor]: vec[T], test: {fun (value: T): bol}): int
fun[exp] take(T: clone)(values[bor]: vec[T], count: int): vec[T]
fun[exp] skip(T: clone)(values[bor]: vec[T], count: int): vec[T]
fun[exp] take_while(T: clone)(values[bor]: vec[T], test: {fun (value: T): bol}): vec[T]
fun[exp] skip_while(T: clone)(values[bor]: vec[T], test: {fun (value: T): bol}): vec[T]
fun[exp] zip_add_int(left[bor]: vec[int], right[bor]: vec[int]): vec[int]
fun[exp] zip(A: clone, B: clone)(left[bor]: vec[A], right[bor]: vec[B]): vec[ZipPair[A, B]]
fun[exp] enumerate(T: clone)(values[bor]: vec[T]): vec[Indexed[T]]
fun[exp] flat_map(T: clone, U: clone)(values[bor]: vec[T], step: {fun (value: T): vec[U]}): vec[U]
fun[exp] partition(T: clone)(values[bor]: vec[T], test: {fun (value: T): bol}): Partition[T]
fun[exp] group_by(T: clone, K: ord + clone)(values[bor]: vec[T], key: {fun (value: T): K}): map[K, vec[T]]
```

They are **eager**: each returns a complete vector or map. For a hot loop,
write the loop directly.

```fol
var numbers: vec[int] = std::vecs::range_int(1, 4);
var texts: vec[str] = std::iter::map_to([bor]numbers, fun (value: int): str = {
    return std::fmt::int_to_str(value);
});
var joined: str = std::iter::fold([bor]texts, "", fun (carried: str, value: str): str = {
    return carried + value;
});
// joined is "123"
```

## `std::heap` — stack, ring-buffer queue, deque, and priority queues

Flat vector helpers plus amortized-O(1) `Queue[T]`, `Deque[T]`, and custom-order
`PriorityQueue[T]`:

<!-- fol: fragment -->
```fol
fun[exp] stack_push(T: clone)(values: vec[T], value: T): vec[T]
fun[exp] queue_push(T: clone)(values: vec[T], value: T): vec[T]
fun[exp] queue_pop(T: clone)(values: vec[T]): vec[T]
fun[exp] queue_front(T: clone)(values[bor]: vec[T], fallback: T): T
fun[exp] heap_push(T: ord + clone)(values: vec[T], value: T): vec[T]
fun[exp] heap_peek(T: ord + clone)(values[bor]: vec[T], fallback: T): T
fun[exp] heap_pop(T: ord + clone)(values: vec[T]): vec[T]
fun[exp] heap_drain(T: ord + clone)(values: vec[T]): vec[T]

typ[exp] Queue(T): rec = { slots: vec[opt[T]], head: int, count: int };
typ[exp] QueuePop(T): rec = { queue: Queue[T], value: opt[T] };
fun[exp] queue_new(T)(): Queue[T]
fun[exp] queue_len(T)(q[bor]: Queue[T]): int
fun[exp] queue_is_empty(T)(q[bor]: Queue[T]): bol
fun[exp] queue_push_back(T: clone)(q: Queue[T], value: T): Queue[T]
fun[exp] queue_pop_front(T: clone)(q: Queue[T]): QueuePop[T]
fun[exp] queue_peek_front(T: clone)(q[bor]: Queue[T]): opt[T]
fun[exp] queue_to_vec(T: clone)(q[bor]: Queue[T]): vec[T]

typ[exp] Deque(T): rec = { slots: vec[opt[T]], head: int, count: int };
typ[exp] DequePop(T): rec = { deque: Deque[T], value: opt[T] };
fun[exp] deque_new(T)(): Deque[T]
fun[exp] deque_len(T)(d[bor]: Deque[T]): int
fun[exp] deque_is_empty(T)(d[bor]: Deque[T]): bol
fun[exp] deque_push_back(T: clone)(d: Deque[T], value: T): Deque[T]
fun[exp] deque_push_front(T: clone)(d: Deque[T], value: T): Deque[T]
fun[exp] deque_pop_front(T: clone)(d: Deque[T]): DequePop[T]
fun[exp] deque_pop_back(T: clone)(d: Deque[T]): DequePop[T]
fun[exp] deque_peek_front(T: clone)(d[bor]: Deque[T]): opt[T]
fun[exp] deque_peek_back(T: clone)(d[bor]: Deque[T]): opt[T]
fun[exp] deque_to_vec(T: clone)(d[bor]: Deque[T]): vec[T]

typ[exp] PriorityQueue(T): rec = { items: vec[T] };
typ[exp] PqPop(T): rec = { queue: PriorityQueue[T], value: opt[T] };
fun[exp] pq_new(T)(): PriorityQueue[T]
fun[exp] pq_len(T)(pq[bor]: PriorityQueue[T]): int
fun[exp] pq_is_empty(T)(pq[bor]: PriorityQueue[T]): bol
fun[exp] pq_peek(T: clone)(pq[bor]: PriorityQueue[T]): opt[T]
fun[exp] pq_push(T: clone)(pq: PriorityQueue[T], value: T, cmp: {fun (a: T, b: T): int}): PriorityQueue[T]
fun[exp] pq_pop(T: clone)(pq: PriorityQueue[T], cmp: {fun (a: T, b: T): int}): PqPop[T]
```

## `std::grid` — 2D over one flat vector

A grid is a vector plus a width, addressed row-major.

<!-- fol: fragment -->
```fol
fun[exp] offset(width: int, row: int, col: int): int
fun[exp] in_bounds(width: int, height: int, row: int, col: int): bol
fun[exp] make(T: clone)(width: int, height: int, fill: T): vec[T]
fun[exp] cell(T: clone)(cells[bor]: vec[T], width: int, row: int, col: int, fallback: T): T
fun[exp] put(T: clone)(cells: vec[T], width: int, row: int, col: int, value: T): vec[T]
fun[exp] row_of(T: clone)(cells[bor]: vec[T], width: int, row: int, fallback: T): vec[T]
fun[exp] column_of(T: clone)(cells[bor]: vec[T], width: int, height: int, col: int, fallback: T): vec[T]
fun[exp] neighbours(T: clone)(cells[bor]: vec[T], width: int, row: int, col: int, fallback: T): vec[T]
```

```fol
var origin: Point = { x = 0, y = 0 };
var mark: Point = { x = 9, y = 9 };
var board: vec[Point] = std::grid::make(3, 3, origin);
var marked: vec[Point] = std::grid::put(board, 3, 1, 1, mark);
var centre: Point = std::grid::cell([bor]marked, 3, 1, 1, origin);
// centre.x is 9
```
