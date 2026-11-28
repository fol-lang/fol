//! Tarjan's strongly connected components, iterative.

/// The components of the graph with successor lists `succ`, each sorted, in
/// completion order: every component comes after the components it reaches.
pub(crate) fn tarjan(succ: &[Vec<usize>]) -> Vec<Vec<usize>> {
    const UNVISITED: usize = usize::MAX;
    let count = succ.len();
    let mut index = vec![UNVISITED; count];
    let mut low = vec![0; count];
    let mut on_stack = vec![false; count];
    let mut stack = Vec::new();
    let mut call: Vec<(usize, usize)> = Vec::new();
    let mut next = 0;
    let mut out = Vec::new();

    for root in 0..count {
        if index[root] != UNVISITED {
            continue;
        }
        index[root] = next;
        low[root] = next;
        next += 1;
        stack.push(root);
        on_stack[root] = true;
        call.push((root, 0));

        while let Some(&(node, edge)) = call.last() {
            if let Some(&to) = succ[node].get(edge) {
                if let Some(frame) = call.last_mut() {
                    frame.1 += 1;
                }
                if index[to] == UNVISITED {
                    index[to] = next;
                    low[to] = next;
                    next += 1;
                    stack.push(to);
                    on_stack[to] = true;
                    call.push((to, 0));
                } else if on_stack[to] {
                    low[node] = low[node].min(index[to]);
                }
                continue;
            }
            call.pop();
            if let Some(&(parent, _)) = call.last() {
                low[parent] = low[parent].min(low[node]);
            }
            if low[node] == index[node] {
                let mut component = Vec::new();
                while let Some(member) = stack.pop() {
                    on_stack[member] = false;
                    component.push(member);
                    if member == node {
                        break;
                    }
                }
                component.sort_unstable();
                out.push(component);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::tarjan;

    #[test]
    fn components_come_after_what_they_reach() {
        // 0 -> 1 <-> 2 -> 3, 4 alone
        let succ = vec![vec![1], vec![2], vec![1, 3], vec![], vec![]];
        assert_eq!(tarjan(&succ), vec![vec![3], vec![1, 2], vec![0], vec![4]]);
    }

    #[test]
    fn self_loops_and_long_chains_do_not_recurse() {
        let count = 100_000;
        let mut succ: Vec<Vec<usize>> = (0..count).map(|node| vec![node + 1]).collect();
        succ[count - 1] = vec![0];
        let components = tarjan(&succ);
        assert_eq!(components.len(), 1);
        assert_eq!(components[0].len(), count);
    }
}
