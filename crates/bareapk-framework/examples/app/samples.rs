//! Prints what the main thread did in the start, from looks at its stack.

use std::collections::HashMap;

fn print_list(title: &str, counts: HashMap<&str, u32>, all: u32, lines: usize) {
    println!("\n{title}");
    let mut sorted: Vec<_> = counts.into_iter().collect();
    sorted.sort_by_key(|(name, count)| (std::cmp::Reverse(*count), *name));
    for (name, count) in sorted.into_iter().take(lines) {
        println!("{:>5.1}% {count:>5}  {name}", f64::from(count) * 100.0 / f64::from(all.max(1)));
    }
}

/// The stacks have the outermost method first.
pub fn print(stacks: &HashMap<Vec<String>, u32>) {
    let all = stacks.values().sum();
    println!("{all} looks at the main thread");
    let (mut inner, mut whole) = (HashMap::<&str, u32>::new(), HashMap::<&str, u32>::new());
    for (stack, count) in stacks {
        if let Some(last) = stack.last() {
            *inner.entry(last).or_default() += count;
        }
        let mut names: Vec<&str> =
            stack.iter().map(|s| s.rsplit_once(':').map_or(s.as_str(), |(name, _)| name)).collect();
        names.sort_unstable();
        names.dedup();
        names.into_iter().for_each(|name| *whole.entry(name).or_default() += count);
    }
    print_list("with everything that they call", whole, all, 170);
    print_list("alone", inner, all, 60);
}
