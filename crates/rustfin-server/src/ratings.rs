//! Age ratings: from what each country prints on a film to an age from 0 to 18.

/// Where people look when the owner's own country says nothing.
const ELSEWHERE: &str = "US";

/// Many countries say "parental guidance" without an age. Ireland and the United Kingdom say what they mean by it:
/// a film for children of about 8 and older. So that is what it counts as everywhere.
const GUIDANCE: u8 = 8;

type Ages = &'static [(&'static str, u8)];

/// For each country the age that each rating is for. A rating is left out when it says nothing about age ("not
/// rated", "exempt") or forbids the film. Ages as in TMDb's own list of ratings (`/3/certification/movie/list`) and
/// <https://en.wikipedia.org/wiki/Motion_picture_content_rating_system>, and for Japan as in
/// <https://www.eirin.jp/english/008.html>. All read on 2026-12-27.
#[rustfmt::skip]
const SYSTEMS: [(&str, Ages); 17] = [
    // Motion Picture Association. Below 17 an adult has to come along for R, and nobody of 17 gets in for NC-17.
    ("US", &[("G", 0), ("PG", GUIDANCE), ("PG-13", 13), ("R", 17), ("NC-17", 18)]),
    // British Board of Film Classification
    ("GB", &[("U", 0), ("PG", GUIDANCE), ("12A", 12), ("12", 12), ("15", 15), ("18", 18), ("R18", 18)]),
    // Irish Film Classification Office
    ("IE", &[("G", 0), ("PG", GUIDANCE), ("12A", 12), ("12", 12), ("15A", 15), ("15", 15), ("16", 16), ("18", 18)]),
    // The provinces. The numbers with a plus are Quebec's.
    ("CA", &[("G", 0), ("PG", GUIDANCE), ("14A", 14), ("18A", 18), ("R", 18), ("A", 18),
             ("13+", 13), ("16+", 16), ("18+", 18)]),
    // Australian Classification. M is for a "mature audience" without an age, and comes right before MA 15+.
    ("AU", &[("G", 0), ("PG", GUIDANCE), ("M", 15), ("MA 15+", 15), ("R 18+", 18), ("X 18+", 18)]),
    // Classification Office. R alone is for "a certain audience", which can be any.
    ("NZ", &[("G", 0), ("PG", GUIDANCE), ("M", 16), ("R13", 13), ("RP13", 13), ("R15", 15), ("R16", 16),
             ("RP16", 16), ("R18", 18), ("RP18", 18), ("R", 18)]),
    // Freiwillige Selbstkontrolle der Filmwirtschaft
    ("DE", &[("0", 0), ("6", 6), ("12", 12), ("16", 16), ("18", 18)]),
    // Centre national du cinéma. "-10" is only for TV, and as in the list of ratings there:
    // <https://en.wikipedia.org/wiki/Television_content_rating_system>.
    ("FR", &[("TP", 0), ("U", 0), ("10", 10), ("12", 12), ("16", 16), ("18", 18)]),
    // Kijkwijzer
    ("NL", &[("AL", 0), ("6", 6), ("9", 9), ("12", 12), ("14", 14), ("16", 16), ("18", 18)]),
    // Instituto de la Cinematografía y de las Artes Audiovisuales
    ("ES", &[("A", 0), ("Ai", 0), ("7", 7), ("7i", 7), ("12", 12), ("16", 16), ("18", 18), ("X", 18)]),
    // Ministero della Cultura. Until 2021 a film was forbidden below 14 or 18, "vietato ai minori":
    // <https://it.wikipedia.org/wiki/Visto_censura>.
    ("IT", &[("T", 0), ("6+", 6), ("10+", 10), ("14+", 14), ("VM14", 14), ("18+", 18), ("VM18", 18)]),
    // Mediemyndigheten
    ("SE", &[("Btl", 0), ("7", 7), ("11", 11), ("15", 15)]),
    // Medietilsynet
    ("NO", &[("A", 0), ("6", 6), ("9", 9), ("12", 12), ("15", 15), ("18", 18)]),
    // Medierådet
    ("DK", &[("A", 0), ("7", 7), ("11", 11), ("15", 15)]),
    // Kansallinen audiovisuaalinen instituutti
    ("FI", &[("S", 0), ("K-7", 7), ("K-12", 12), ("K-16", 16), ("K-18", 18),
             ("7", 7), ("12", 12), ("16", 16), ("18", 18)]),
    // Classificação Indicativa
    ("BR", &[("L", 0), ("6", 6), ("10", 10), ("12", 12), ("14", 14), ("16", 16), ("18", 18)]),
    // Eirin
    ("JP", &[("G", 0), ("PG12", 12), ("R15+", 15), ("R18+", 18)]),
];

/// One release of a film in a country.
pub struct Release<'a> {
    pub country: &'a str,
    /// As TMDb counts them: 1 to 3 are in cinemas, then to download, on disc and on TV.
    pub kind: u8,
    pub rating: &'a str,
}

/// The age a film is for: as `country` says, or else the United States. None: neither says something we know.
pub fn age(country: &str, releases: &[Release]) -> Option<u8> {
    let there = |country| {
        let here = releases.iter().filter(|release| release.country == country);
        let known = here.filter_map(|release| {
            let is_in_cinemas = (1..=3).contains(&release.kind);
            Some((is_in_cinemas, read(country, release.rating)?))
        });
        // What cinemas had to go by comes first: the rest is often rated by whoever sells it. Of several the
        // strictest, because nobody knows which one the owner's file is.
        known.max().map(|(_, age)| age)
    };
    there(country).or_else(|| there(ELSEWHERE))
}

fn read(country: &str, rating: &str) -> Option<u8> {
    // People type them in: `MA15+`, `MA 15+`, `-12` and `12`.
    let plain = |text: &str| {
        let kept = text.chars().filter(|c| c.is_alphanumeric());
        kept.collect::<String>().to_uppercase()
    };
    let (_, ages) = SYSTEMS.iter().find(|(of, _)| *of == country)?;
    let rating = plain(rating);
    let known = ages.iter().find(|(name, _)| plain(name) == rating);
    known.map(|(_, age)| *age)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_owners_country_comes_first_and_then_the_united_states() {
        let of = |country: &str, releases: &[(&str, u8, &str)]| {
            let releases: Vec<_> = releases
                .iter()
                .map(|&(country, kind, rating)| Release {
                    country,
                    kind,
                    rating,
                })
                .collect();
            age(country, &releases)
        };
        for (country, releases, expected) in [
            ("DE", &[("US", 3, "R"), ("DE", 3, "12")][..], Some(12)),
            ("DE", &[("US", 3, "R"), ("FR", 3, "12")], Some(17)),
            ("DE", &[("DE", 3, ""), ("US", 3, "PG-13")], Some(13)),
            ("DE", &[("DE", 3, "soon"), ("US", 3, "G")], Some(0)),
            ("DE", &[("FR", 3, "12"), ("US", 3, "NR")], None),
            ("US", &[], None),
            // One that isn't in the table.
            ("PL", &[("PL", 3, "15"), ("US", 3, "PG")], Some(8)),
            ("PL", &[("PL", 3, "15")], None),
            // The same letters mean something else elsewhere.
            ("CA", &[("CA", 3, "R")], Some(18)),
            ("ES", &[("ES", 3, "A")], Some(0)),
            ("CA", &[("CA", 3, "A")], Some(18)),
            // Of several: the cinema's, and then the strictest.
            ("FR", &[("FR", 4, "18"), ("FR", 3, "12")], Some(12)),
            ("US", &[("US", 3, "PG-13"), ("US", 1, "R")], Some(17)),
            ("US", &[("US", 5, "R"), ("US", 3, "NR")], Some(17)),
            ("US", &[("US", 5, "PG"), ("US", 4, "R")], Some(17)),
            // As people type them.
            ("AU", &[("AU", 3, " ma15+ ")], Some(15)),
            ("FR", &[("FR", 3, "-16")], Some(16)),
            ("FR", &[("FR", 6, "10"), ("US", 3, "R")], Some(10)),
            // As it was until 2021.
            ("IT", &[("IT", 3, "VM14"), ("US", 3, "R")], Some(14)),
            ("IT", &[("IT", 3, "V.M. 18"), ("US", 3, "R")], Some(18)),
            ("FI", &[("FI", 3, "K12")], Some(12)),
        ] {
            assert_eq!(of(country, releases), expected, "{country} {releases:?}");
        }
    }

    #[test]
    fn every_rating_has_one_age_from_0_to_18() {
        for (country, ages) in SYSTEMS {
            for (name, age) in ages {
                assert!(*age <= 18, "{country} {name}");
                assert_eq!(read(country, name), Some(*age), "{country} {name}");
            }
        }
    }
}
