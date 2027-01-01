//! The number of an operator in the public list of Android, by which apps know it.

const LIST: &str = include_str!("carriers.txt");

/// What a card and its network say of the operator.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Card<'a> {
    pub operator: &'a str,
    pub imsi: Option<&'a str>,
    pub number: Option<&'a str>,
    /// Empty for a card that has none.
    pub name: &'a str,
    pub network: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Carrier {
    pub id: i32,
    parent: Option<i32>,
    pub name: &'static str,
}

/// An operator that another one owns is the specific one. Most have no other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Found {
    pub own: Carrier,
    pub specific: Carrier,
}

fn rows() -> impl Iterator<Item = (Carrier, impl Iterator<Item = &'static str>)> {
    LIST.lines().filter(|line| !line.starts_with('#')).filter_map(|line| {
        let mut parts = line.split('\t');
        let id = parts.next()?.parse().ok()?;
        let parent = parts.next()?.parse().ok();
        Some((Carrier { id, parent, name: parts.next()? }, parts))
    })
}

fn has_operator(networks: &str, operator: &str) -> bool {
    networks.split(',').any(|one| one == operator)
}

/// How well a rule fits to a card. `None` when it does not.
fn score(rule: &str, card: &Card<'_>) -> Option<u32> {
    let mut parts = rule.split(';');
    if !has_operator(parts.next()?, card.operator) {
        return None;
    }
    let mut score = 1 << 8;
    for part in parts {
        let (kind, values) = part.split_once('=')?;
        let any = |said: Option<&str>, fits: fn(&str, &str) -> bool| {
            said.is_some_and(|said| values.split('|').any(|value| fits(said, value)))
        };
        let same = |said: &str, value: &str| said.to_lowercase() == value.to_lowercase();
        let (fits, worth) = match kind {
            "i" => (any(card.imsi, begins), 1 << 7),
            "c" => (any(card.number, |said, value| said.starts_with(value)), 1 << 6),
            "p" => (any(card.network, same), 1 << 3),
            "s" => (any(Some(card.name), same), 1 << 2),
            _ => return None,
        };
        if !fits {
            return None;
        }
        score += worth;
    }
    Some(score)
}

fn begins(imsi: &str, pattern: &str) -> bool {
    let fits = |(digit, wanted): (u8, u8)| wanted == b'x' || digit == wanted;
    imsi.len() >= pattern.len() && imsi.bytes().zip(pattern.bytes()).all(fits)
}

/// The operator of a card: the one whose rule asks for most.
pub(super) fn find(card: &Card<'_>) -> Option<Found> {
    let mut best: Option<(u32, Found)> = None;
    for (carrier, rules) in rows() {
        for score in rules.filter_map(|rule| score(rule, card)) {
            match &mut best {
                Some((most, found)) if score == *most => {
                    // An operator and the one that it owns can have the same rule.
                    if carrier.parent == Some(found.specific.id) {
                        found.specific = carrier;
                    } else if found.specific.parent == Some(carrier.id) {
                        found.own = carrier;
                    }
                }
                Some((most, _)) if score < *most => {}
                _ => best = Some((score, Found { own: carrier, specific: carrier })),
            }
        }
    }
    best.map(|(_, found)| found)
}

/// The operator whose rule asks for these numbers and nothing else.
pub(super) fn of_network(operator: &str) -> Option<i32> {
    let fits = |rule: &str| !rule.contains(';') && has_operator(rule, operator);
    rows().find_map(|(carrier, mut rules)| rules.any(fits).then_some(carrier.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card<'a>(operator: &'a str, name: &'a str) -> Card<'a> {
        Card { operator, name, ..Card::default() }
    }

    #[test]
    fn every_line_can_be_read() {
        let lines = LIST.lines().filter(|line| !line.starts_with('#')).count();
        assert_eq!((rows().count(), lines > 1000), (lines, true));
        for (carrier, rules) in rows() {
            let rules: Vec<&str> = rules.collect();
            let is_right = |rule: &&str| {
                let mut parts = rule.split(';');
                let networks = parts.next().unwrap_or_default();
                let is_number =
                    |one: &str| matches!(one.len(), 5 | 6) && one.bytes().all(|b| b.is_ascii_digit());
                networks.split(',').all(is_number)
                    && parts.all(|part| matches!(part.split_once('='), Some(("i" | "c" | "s" | "p", _))))
            };
            assert!(!rules.is_empty() && rules.iter().all(|rule| is_right(&rule)), "{}", carrier.name);
        }
    }

    #[test]
    fn the_best_rule_wins() {
        let id = |card: Card<'_>| find(&card).map(|found| (found.own.id, found.specific.id));
        // The name on the card says more than the network alone.
        assert_eq!(
            (id(card("26201", "Telekom.de")), id(card("26201", "Other"))),
            (Some((3, 3)), Some((2395, 2395)))
        );
        assert_eq!(id(card("26201", "TELEKOM.DE")), Some((3, 3)));
        let imsi = Card { imsi: Some("234304100000000"), ..card("23430", "") };
        assert_eq!(id(imsi), Some((2, 2)));
        assert_eq!(id(card("99999", "")), None);
        // A card of this one has no name.
        assert_eq!((id(card("23201", "")), id(card("23201", "Other"))), (Some((14, 14)), None));
        assert_eq!(
            (of_network("26201"), of_network("310260"), of_network("99999")),
            (Some(2395), Some(1), None)
        );
        assert!(begins("31015", "31x15") && !begins("310", "31x1"));
    }
}
