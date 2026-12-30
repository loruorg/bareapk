//! Copies of small loops, so that checks and loads go out of them.
//!
//! The first round of a loop gets code of its own. What it has checked and loaded is certain in the later rounds, as far as
//! nothing changes it, and `opt` removes it there. If the loop counts up, a main part follows. It runs as long as the counter
//! is below all lengths and limits that the first round has compared it with, so it needs no such check. The original loop
//! comes last. It does what is left, and throws what there is to throw.
//!
//! A small loop has several rounds behind each other in the part that runs most, so that there are fewer jumps and looks for
//! a collection that waits. The limit of a main part then is one that the last of these rounds still keeps.
//!
//! All are complete copies. So it does not matter for the result which of them runs a round.

use std::collections::{HashMap, HashSet};

use crate::flow::{Block, Kind};
use crate::plan::{Body, Target};

/// Instructions in a loop at most.
const LARGEST: usize = 70;
/// Loops that are copied in one method.
const MOST: usize = 12;
/// The largest step of a counter.
const STEP: i32 = 64;
/// Rounds behind each other at most, and the instructions that they have together. With more rounds the values of all of them
/// need more registers than an x86-64 has.
const ROUNDS: usize = 2;
const UNROLLED: usize = 60;

/// A loop with a main part.
pub struct Counted {
    /// The register that counts.
    pub counter: u16,
    /// The first block of the first round.
    pub head: usize,
    /// Instructions of the first round that compare the counter, or a number near it, with a length or a limit.
    pub uses: HashSet<usize>,
    /// How far the counter gets in the rounds of the main part before the last one.
    pub ahead: i32,
}

struct Loop {
    head: usize,
    /// The blocks, the head first.
    blocks: Vec<usize>,
    /// Those that jump back to the head.
    ends: Vec<usize>,
}

/// For each block, the one that all ways to it go through last. The entry has itself.
fn dominators(body: &Body) -> Vec<usize> {
    const NONE: usize = usize::MAX;
    let flow = &body.flow;
    let order = flow.order();
    let mut place = vec![NONE; flow.blocks.len()];
    order.iter().enumerate().for_each(|(n, b)| place[*b] = n);
    let mut before: Vec<Vec<usize>> = vec![Vec::new(); flow.blocks.len()];
    for b in &order {
        flow.followers(*b).into_iter().for_each(|to| before[to].push(*b));
    }
    let mut up = vec![NONE; flow.blocks.len()];
    up[flow.entry] = flow.entry;
    let mut changed = true;
    while changed {
        changed = false;
        for b in order.iter().filter(|b| **b != flow.entry) {
            let mut found = NONE;
            for p in before[*b].iter().copied().filter(|p| up[*p] != NONE) {
                let (mut x, mut y) = (p, if found == NONE { p } else { found });
                while x != y {
                    if place[x] > place[y] { x = up[x] } else { y = up[y] }
                }
                found = x;
            }
            if found != NONE && up[*b] != found {
                up[*b] = found;
                changed = true;
            }
        }
    }
    up
}

fn dominates(up: &[usize], a: usize, mut b: usize) -> bool {
    while b != a {
        if up[b] == usize::MAX || up[b] == b {
            return false;
        }
        b = up[b];
    }
    true
}

/// The loops without another one inside.
fn innermost(body: &Body, up: &[usize]) -> Vec<Loop> {
    let flow = &body.flow;
    let mut ends: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut before: Vec<Vec<usize>> = vec![Vec::new(); flow.blocks.len()];
    for b in flow.order() {
        for to in flow.followers(b) {
            before[to].push(b);
            if dominates(up, to, b) && flow.blocks[b].next.contains(&to) {
                ends.entry(to).or_default().push(b);
            }
        }
    }
    let make = |head: usize, ends: Vec<usize>| {
        let mut blocks = vec![head];
        let mut work: Vec<usize> = ends.iter().copied().filter(|e| *e != head).collect();
        while let Some(b) = work.pop() {
            if !blocks.contains(&b) {
                blocks.push(b);
                work.extend(&before[b]);
            }
        }
        Loop { head, blocks, ends }
    };
    let is_inner = |l: &Loop| l.blocks[1..].iter().all(|b| !ends.contains_key(b));
    let mut loops: Vec<Loop> = Vec::new();
    for (head, all) in &ends {
        let whole = make(*head, all.clone());
        if is_inner(&whole) {
            loops.push(whole);
            continue;
        }
        // An outer loop can have the same head. For the inner one its end is a way in, like all others.
        let parts = all.iter().map(|end| make(*head, vec![*end])).filter(|l| is_inner(l));
        loops.extend(parts.min_by_key(|l| (l.blocks.len(), l.ends[0])));
    }
    // The order of a map is not the same in each run, and the code should be.
    loops.sort_by_key(|l| l.head);
    loops
}

/// Copies the loops of a method for which that pays.
pub fn copy(body: &mut Body) {
    let up = dominators(body);
    for l in innermost(body, &up).iter().take(MOST) {
        if is_worth(body, l) {
            let counted = counted(body, l, &up);
            copy_one(body, l, counted);
        }
    }
}

fn is_worth(body: &Body, l: &Loop) -> bool {
    let flow = &body.flow;
    let insns = || l.blocks.iter().flat_map(|b| flow.blocks[*b].insns.clone());
    if insns().count() > LARGEST {
        return false;
    }
    let is_quiet = insns().all(|n| match body.calls.get(&n).map(|c| &c.target) {
        // Other instructions that call something end in functions of the runtime.
        None => !matches!(flow.insns[n].insn.code, 0x1d | 0x1e | 0x24..=0x26 | 0x6e..=0x78 | 0xfa..=0xff),
        Some(Target::Inline { exact: true, body, .. }) => body.is_quiet,
        Some(Target::Op(_, op)) => op.is_quiet(),
        Some(_) => false,
    });
    // A handler inside of the loop would need copies too.
    let mut handlers = insns().filter_map(|n| flow.insns[n].catches).flat_map(|c| &flow.catches[c]);
    let reads = insns().any(|n| matches!(flow.insns[n].insn.code, 0x21 | 0x44..=0x58 | 0x60..=0x66));
    is_quiet && reads && handlers.all(|h| !l.blocks.contains(h))
}

/// What a main part needs: the counter, its step, and the instructions that compare it.
struct Main {
    counter: u16,
    step: i32,
    uses: HashSet<usize>,
}

/// The counter of a loop, if one register counts up by a constant in each round.
fn counted(body: &Body, l: &Loop, up: &[usize]) -> Option<Main> {
    let flow = &body.flow;
    // Blocks that each round goes through.
    let always: Vec<usize> =
        l.blocks.iter().copied().filter(|b| l.ends.iter().all(|e| dominates(up, *b, *e))).collect();
    let mut written: HashMap<u16, usize> = HashMap::new();
    for n in l.blocks.iter().flat_map(|b| flow.blocks[*b].insns.clone()) {
        for r in body.facts.written(n) {
            *written.entry(r).or_default() += 1;
        }
    }
    let all = || always.iter().flat_map(|b| flow.blocks[*b].insns.clone());
    let mut found = all().filter_map(|n| {
        let i = &flow.insns[n].insn;
        let counts = matches!(i.code, 0xd0 | 0xd8) && i.a == i.b && (1..=STEP).contains(&(i.literal as i32));
        (counts && written.get(&i.a) == Some(&1)).then_some((i.a, i.literal as i32))
    });
    let (counter, step) = found.next()?;
    let uses: HashSet<usize> = all()
        .filter(|n| {
            let i = &flow.insns[*n].insn;
            // `a < b` and `a >= b` limit `a`, the other two `b`.
            matches!(i.code, 0x44..=0x51 | 0x34..=0x37)
        })
        .collect();
    let has_access = uses.iter().any(|n| flow.insns[*n].insn.code >= 0x44);
    has_access.then_some(Main { counter, step, uses })
}

/// Appends a copy of the blocks of a loop. Jumps back to the head go to `again`. The result has the new place of each block
/// and of each instruction.
fn append(body: &mut Body, l: &Loop, again: Option<usize>) -> (HashMap<usize, usize>, HashMap<usize, usize>) {
    let first = body.flow.blocks.len();
    let places: HashMap<usize, usize> = l.blocks.iter().enumerate().map(|(n, b)| (*b, first + n)).collect();
    let mut insns = HashMap::new();
    for b in &l.blocks {
        let old = &body.flow.blocks[*b];
        let (range, is_cold) = (old.insns.clone(), old.is_cold);
        let to = |t: &usize| {
            let copy = places.get(t).copied().unwrap_or(*t);
            if *t == l.head { again.unwrap_or(copy) } else { copy }
        };
        let next = old.next.iter().map(to).collect();
        let start = body.flow.insns.len();
        for n in range {
            insns.insert(n, body.flow.insns.len());
            let step = body.flow.insns[n].clone();
            body.flow.insns.push(step);
            body.facts.copy(n);
            if let Some(call) = body.calls.get(&n).cloned() {
                body.calls.insert(body.flow.insns.len() - 1, call);
            }
            if let Some(known) = body.known.get(&n).copied() {
                body.known.insert(body.flow.insns.len() - 1, known);
            }
        }
        let insns = start..body.flow.insns.len();
        body.flow.blocks.push(Block { insns, next, is_loop: false, is_cold, kind: Kind::Code });
    }
    (places, insns)
}

/// Appends the rounds of a loop behind each other. After the last one the code goes to `again`.
fn append_rounds(body: &mut Body, l: &Loop, rounds: usize, again: usize) {
    for n in 1..=rounds {
        let next = body.flow.blocks.len() + l.blocks.len();
        append(body, l, Some(if n == rounds { again } else { next }));
    }
}

/// Instructions of a loop, with those of methods that are a part of it.
fn size(body: &Body, l: &Loop) -> usize {
    let one = |n| match body.calls.get(&n).map(|c| &c.target) {
        Some(Target::Inline { body, .. }) => body.flow.insns.len(),
        _ => 1,
    };
    l.blocks.iter().flat_map(|b| body.flow.blocks[*b].insns.clone()).map(one).sum()
}

fn copy_one(body: &mut Body, l: &Loop, counted: Option<Main>) {
    let rounds = (UNROLLED / size(body, l).max(1)).clamp(1, ROUNDS);
    let old = body.flow.blocks.len();
    // The first round comes first, then the two blocks in front of the main part, then that.
    let (limit, guard) = (old + l.blocks.len(), old + l.blocks.len() + 1);
    let (first, insns) = append(body, l, Some(if counted.is_some() { limit } else { l.head }));
    let head = first[&l.head];
    if let Some(Main { counter, step, uses }) = counted {
        let number = body.counted.len();
        let uses = uses.iter().map(|n| insns[n]).collect();
        body.counted.push(Counted { counter, head, uses, ahead: step * (rounds as i32 - 1) });
        let made = |next, kind| Block { insns: 0..0, next, is_loop: false, is_cold: false, kind };
        body.flow.blocks.push(made(vec![guard], Kind::Limit(number)));
        body.flow.blocks.push(made(vec![guard + 1, l.head], Kind::Guard(number)));
        append_rounds(body, l, rounds, guard);
        body.flow.blocks[guard + 1].is_loop = true;
    } else if rounds > 1 {
        let second = body.flow.blocks.len();
        append_rounds(body, l, rounds - 1, l.head);
        for b in &l.ends {
            body.flow.blocks[*b].next.iter_mut().filter(|to| **to == l.head).for_each(|to| *to = second);
        }
    }
    // Everybody else enters the loop by its first round.
    for b in (0..old).filter(|b| !l.blocks.contains(b)) {
        body.flow.blocks[b].next.iter_mut().filter(|to| **to == l.head).for_each(|to| *to = head);
    }
    if body.flow.entry == l.head {
        body.flow.entry = head;
    }
}
