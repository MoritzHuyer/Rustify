//! Schlaue Playlists: Statt fester Titel haben sie eine Regel und füllen sich damit bei jedem
//! Öffnen neu. Gerechnet wird nur mit den Herzen und dem Verlauf auf diesem PC.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::history::{self, Play};

const DAY: u64 = 24 * 60 * 60;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Source {
    #[default]
    Liked,
    /// Alles, was schon einmal lief
    Heard,
}

impl Source {
    pub const ALL: [(Self, &str); 2] = [
        (Self::Liked, "Liked Songs"),
        (Self::Heard, "Everything I've played"),
    ];
}

/// Wann ein Titel zuletzt lief
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum When {
    #[default]
    Any,
    Never,
    /// Seit so vielen Tagen nicht mehr (oder noch nie)
    NotFor(u16),
    /// In den letzten so vielen Tagen
    Within(u16),
}

impl When {
    pub const ALL: [(Self, &str); 9] = [
        (Self::Any, "Doesn't matter"),
        (Self::Never, "Never"),
        (Self::NotFor(30), "Not for a month"),
        (Self::NotFor(90), "Not for 3 months"),
        (Self::NotFor(180), "Not for 6 months"),
        (Self::NotFor(365), "Not for a year"),
        (Self::Within(7), "In the last 7 days"),
        (Self::Within(30), "In the last month"),
        (Self::Within(365), "In the last year"),
    ];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Order {
    /// Neue Herzen oder zuletzt Gehörtes zuerst
    #[default]
    Newest,
    MostPlayed,
    LongestAgo,
    /// Jeden Tag neu gemischt
    Shuffled,
}

impl Order {
    pub const ALL: [(Self, &str); 4] = [
        (Self::Newest, "Newest first"),
        (Self::MostPlayed, "Most played first"),
        (Self::LongestAgo, "Longest ago first"),
        (Self::Shuffled, "Mixed, new every day"),
    ];
}

/// So oft muss ein Titel mindestens gelaufen sein.
pub const PLAYS: [(u16, &str); 6] = [
    (0, "Any number"),
    (2, "2 or more"),
    (5, "5 or more"),
    (10, "10 or more"),
    (25, "25 or more"),
    (50, "50 or more"),
];

/// So viele Titel kommen höchstens hinein, 0: alle.
pub const LIMITS: [(u16, &str); 5] = [
    (25, "25 songs"),
    (50, "50 songs"),
    (100, "100 songs"),
    (250, "250 songs"),
    (0, "All that fit"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rule {
    pub source: Source,
    pub when: When,
    pub plays: u16,
    pub order: Order,
    pub limit: u16,
}

impl Default for Rule {
    fn default() -> Self {
        Self {
            source: Source::Liked,
            when: When::NotFor(90),
            plays: 0,
            order: Order::Shuffled,
            limit: 50,
        }
    }
}

/// Vorschläge, mit denen man gleich anfangen kann
pub const IDEAS: [(&str, Rule); 4] = [
    (
        "Forgotten favorites",
        Rule {
            source: Source::Liked,
            when: When::NotFor(90),
            plays: 0,
            order: Order::Shuffled,
            limit: 50,
        },
    ),
    (
        "Never played",
        Rule {
            source: Source::Liked,
            when: When::Never,
            plays: 0,
            order: Order::Newest,
            limit: 0,
        },
    ),
    (
        "My all-time top 100",
        Rule {
            source: Source::Heard,
            when: When::Any,
            plays: 2,
            order: Order::MostPlayed,
            limit: 100,
        },
    ),
    (
        "This month",
        Rule {
            source: Source::Heard,
            when: When::Within(30),
            plays: 0,
            order: Order::MostPlayed,
            limit: 50,
        },
    ),
];

impl Rule {
    /// Kurz in Worten, z. B. "Liked Songs · not played for 3 months"
    pub fn describe(&self) -> String {
        let mut parts = vec![label(&Source::ALL, self.source).to_string()];
        match self.when {
            When::Any => {}
            When::Never => parts.push("never played".into()),
            When::NotFor(_) => {
                let label = label(&When::ALL, self.when);
                parts.push(label.replace("Not for", "not played for"));
            }
            When::Within(_) => {
                let label = label(&When::ALL, self.when);
                parts.push(label.replace("In the", "played in the"));
            }
        }
        if self.plays > 0 && self.when != When::Never {
            parts.push(format!("{} plays", label(&PLAYS, self.plays)));
        }
        parts.join(" · ")
    }

    /// Sucht die passenden Titel aus. `liked`: das neueste Herz zuerst
    pub fn choose(&self, liked: &[String], plays: &[Play], now: u64) -> Vec<String> {
        let heard = history::by_track(plays);
        // Bei "in the last month" zählt auch nur, wie oft es in diesem Monat lief.
        let recent = match self.when {
            When::Within(days) => {
                let start = now.saturating_sub(u64::from(days) * DAY);
                let recent = plays.iter().filter(|play| play.at >= start);
                history::by_track(recent)
            }
            _ => heard.clone(),
        };
        let count = |id: &str| recent.get(id).map_or(0, |(count, _)| *count);
        let stats = |id: &str| heard.get(id).copied().unwrap_or_default();
        let mut ids: Vec<String> = match self.source {
            Source::Liked => {
                let mut seen = HashSet::new();
                liked
                    .iter()
                    .filter(|id| seen.insert(*id))
                    .cloned()
                    .collect()
            }
            Source::Heard => {
                let mut all: Vec<(&str, u64)> =
                    heard.iter().map(|(id, (_, last))| (*id, *last)).collect();
                all.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
                all.into_iter().map(|(id, _)| id.to_string()).collect()
            }
        };
        ids.retain(|id| {
            let (all, last) = stats(id);
            let since = |days: u16| now.saturating_sub(u64::from(days) * DAY);
            let fits = match self.when {
                When::Any => true,
                When::Never => all == 0,
                When::NotFor(days) => last < since(days),
                When::Within(days) => all > 0 && last >= since(days),
            };
            fits && (self.when == When::Never || count(id) >= usize::from(self.plays))
        });
        match self.order {
            Order::Newest => {}
            Order::MostPlayed => ids.sort_by_key(|id| std::cmp::Reverse(count(id))),
            // Noch nie Gehörtes steht ganz vorn.
            Order::LongestAgo => ids.sort_by_key(|id| stats(id).1),
            Order::Shuffled => fastrand::Rng::with_seed(now / DAY).shuffle(&mut ids),
        }
        if self.limit > 0 {
            ids.truncate(self.limit.into());
        }
        ids
    }
}

/// Der Text zu einem Wert aus einer der Listen oben
pub fn label<T: PartialEq>(all: &[(T, &'static str)], value: T) -> &'static str {
    let found = all.iter().find(|(other, _)| *other == value);
    found.map_or("", |(_, label)| label)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_000 * DAY;

    fn play(id: &str, days_ago: u64) -> Play {
        Play {
            at: NOW - days_ago * DAY,
            id: id.into(),
            ms: 60_000,
        }
    }

    fn rule(source: Source, when: When, plays: u16, order: Order) -> Rule {
        Rule {
            source,
            when,
            plays,
            order,
            limit: 0,
        }
    }

    #[test]
    fn finds_forgotten_favourites() {
        let liked = ["new", "old", "never", "old"].map(String::from);
        let plays = [
            play("old", 200),
            play("new", 200),
            play("new", 3),
            play("x", 400),
        ];
        let choose = |rule: Rule| rule.choose(&liked, &plays, NOW);
        let liked_and = |when, order| choose(rule(Source::Liked, when, 0, order));
        assert_eq!(liked_and(When::NotFor(90), Order::Newest), ["old", "never"]);
        assert_eq!(
            liked_and(When::NotFor(90), Order::LongestAgo),
            ["never", "old"]
        );
        assert_eq!(liked_and(When::Never, Order::Newest), ["never"]);
        assert_eq!(liked_and(When::Within(7), Order::Newest), ["new"]);
        assert_eq!(
            liked_and(When::Any, Order::MostPlayed),
            ["new", "old", "never"]
        );
        // Mindestens zweimal gehört
        let often = rule(Source::Liked, When::Any, 2, Order::Newest);
        assert_eq!(choose(often), ["new"]);
        // "Nie gehört" und "mindestens zweimal" geht nicht zusammen, dann gilt "nie".
        let never = rule(Source::Liked, When::Never, 2, Order::Newest);
        assert_eq!(choose(never), ["never"]);
        let everything = rule(Source::Heard, When::Any, 0, Order::Newest);
        assert_eq!(choose(everything), ["new", "old", "x"]);
        let two = Rule {
            limit: 2,
            ..everything
        };
        assert_eq!(choose(two).len(), 2);
    }

    #[test]
    fn counts_only_the_wanted_time() {
        // "a" lief früher viel, diesen Monat aber seltener als "b".
        let mut plays = vec![play("a", 300); 9];
        plays.extend([play("a", 2), play("b", 3), play("b", 4)]);
        let month = rule(Source::Heard, When::Within(30), 0, Order::MostPlayed);
        assert_eq!(month.choose(&[], &plays, NOW), ["b", "a"]);
        let often = Rule { plays: 2, ..month };
        assert_eq!(often.choose(&[], &plays, NOW), ["b"]);
    }

    #[test]
    fn stays_mixed_the_same_all_day() {
        let liked: Vec<String> = (0..60).map(|n| n.to_string()).collect();
        let rule = Rule::default();
        let today = rule.choose(&liked, &[], NOW);
        assert_eq!(today.len(), 50);
        assert_eq!(rule.choose(&liked, &[], NOW + DAY / 2), today);
        assert_ne!(rule.choose(&liked, &[], NOW + DAY), today);
    }

    #[test]
    fn says_what_it_does_and_survives_a_restart() {
        assert_eq!(
            Rule::default().describe(),
            "Liked Songs · not played for 3 months"
        );
        let text = serde_json::to_string(&IDEAS[2].1).unwrap();
        assert_eq!(serde_json::from_str::<Rule>(&text).unwrap(), IDEAS[2].1);
        assert_eq!(serde_json::from_str::<Rule>("{}").unwrap(), Rule::default());
        // Alles, was in den Vorschlägen steht, gibt es auch zum Auswählen.
        for (_, rule) in IDEAS {
            assert!(!label(&When::ALL, rule.when).is_empty());
            assert!(!label(&PLAYS, rule.plays).is_empty());
            assert!(!label(&LIMITS, rule.limit).is_empty());
        }
    }
}
