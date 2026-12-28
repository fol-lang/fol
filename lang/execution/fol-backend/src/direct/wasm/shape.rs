//! The order of blocks and the loops among them.

/// The blocks that are reached from one, each before those it leads to but for the
/// ways back in loops.
pub fn order(next: &[Vec<usize>], start: usize) -> Vec<usize> {
    let mut is_seen = vec![false; next.len()];
    let mut done = Vec::new();
    let mut path = vec![(start, 0)];
    is_seen[start] = true;
    while let Some((block, at)) = path.last_mut() {
        match next[*block].get(*at) {
            Some(&to) => {
                *at += 1;
                if !is_seen[to] {
                    is_seen[to] = true;
                    path.push((to, 0));
                }
            }
            None => {
                done.push(*block);
                path.pop();
            }
        }
    }
    done.reverse();
    done
}

/// The loops among some of the blocks: groups that lead from each member to every
/// other, by ways within the part.
pub fn components(next: &[Vec<usize>], part: &[usize]) -> Vec<Vec<usize>> {
    const NONE: usize = usize::MAX;
    let mut is_inside = vec![false; next.len()];
    part.iter().for_each(|&block| is_inside[block] = true);
    let mut number = vec![NONE; next.len()];
    let mut lowest = vec![NONE; next.len()];
    let mut is_open = vec![false; next.len()];
    let mut open = Vec::new();
    let mut found = Vec::new();
    let mut count = 0;
    for &start in part {
        if number[start] != NONE {
            continue;
        }
        let mut path = vec![(start, 0)];
        while let Some(&mut (block, ref mut at)) = path.last_mut() {
            if *at == 0 {
                number[block] = count;
                lowest[block] = count;
                count += 1;
                open.push(block);
                is_open[block] = true;
            }
            let mut deeper = None;
            while let Some(&to) = next[block].get(*at) {
                *at += 1;
                if !is_inside[to] {
                    continue;
                }
                if number[to] == NONE {
                    deeper = Some(to);
                    break;
                }
                if is_open[to] {
                    lowest[block] = lowest[block].min(number[to]);
                }
            }
            *at = (*at).max(1);
            if let Some(to) = deeper {
                path.push((to, 0));
                continue;
            }
            path.pop();
            if let Some(&(parent, _)) = path.last() {
                lowest[parent] = lowest[parent].min(lowest[block]);
            }
            if lowest[block] == number[block] {
                let mut members = Vec::new();
                while let Some(member) = open.pop() {
                    is_open[member] = false;
                    members.push(member);
                    if member == block {
                        break;
                    }
                }
                if members.len() > 1 || next[block].contains(&block) {
                    found.push(members);
                }
            }
        }
    }
    found
}

/// How the blocks of a function nest.
pub struct Shape {
    /// The place of each block in the order, or none for one that is not reached.
    pub places: Vec<usize>,
    pub order: Vec<usize>,
    /// The blocks after each one that several ways lead to and that it dominates,
    /// the last in order first.
    pub joined: Vec<Vec<usize>>,
    pub is_join: Vec<bool>,
    pub is_loop: Vec<bool>,
}

impl Shape {
    /// The shape of a function. Blocks in `labeled` get a label in any case.
    pub fn of(next: &[Vec<usize>], labeled: &[usize]) -> Self {
        const NONE: usize = usize::MAX;
        let order = order(next, 0);
        let mut places = vec![NONE; next.len()];
        for (place, &block) in order.iter().enumerate() {
            places[block] = place;
        }
        let mut before: Vec<Vec<usize>> = vec![Vec::new(); next.len()];
        for &block in &order {
            for &to in &next[block] {
                before[to].push(block);
            }
        }
        // The nearest block that every way to a block leads through, by places.
        let mut above = vec![NONE; order.len()];
        above[0] = 0;
        let mut changed = true;
        while changed {
            changed = false;
            for (place, block) in order.iter().enumerate().skip(1) {
                let mut found = NONE;
                for from in &before[*block] {
                    let mut one = places[*from];
                    if above[one] == NONE {
                        continue;
                    }
                    if found == NONE {
                        found = one;
                        continue;
                    }
                    let mut two = found;
                    while one != two {
                        if one > two {
                            one = above[one];
                        } else {
                            two = above[two];
                        }
                    }
                    found = one;
                }
                if above[place] != found {
                    above[place] = found;
                    changed = true;
                }
            }
        }
        let mut joined = vec![Vec::new(); next.len()];
        let mut is_join = vec![false; next.len()];
        let mut is_loop = vec![false; next.len()];
        for (place, &block) in order.iter().enumerate() {
            let ways = before[block].iter();
            let forward = ways.filter(|&&from| places[from] < place).count();
            is_loop[block] = forward < before[block].len();
            is_join[block] = forward > 1 || (forward > 0 && labeled.contains(&block));
        }
        for (place, &block) in order.iter().enumerate().skip(1).rev() {
            if is_join[block] {
                joined[order[above[place]]].push(block);
            }
        }
        Self {
            places,
            order,
            joined,
            is_join,
            is_loop,
        }
    }
}
