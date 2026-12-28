//! Age ratings: from what each country prints on a film, or shows with a series, to an age from 0 to 18.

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

/// The same for series, which many countries rate in another way. Ages as in TMDb's own list of ratings
/// (`/3/certification/tv/list`) and <https://en.wikipedia.org/wiki/Television_content_rating_system>, and for the
/// United States as in <https://en.wikipedia.org/wiki/TV_Parental_Guidelines>. All read on 2026-12-28.
#[rustfmt::skip]
const SERIES: [(&str, Ages); 8] = [
    // TV Parental Guidelines. TV-Y is for all children, and FV only says that the violence is fantasy.
    ("US", &[("TV-Y", 0), ("TV-G", 0), ("TV-Y7", 7), ("TV-Y7-FV", 7), ("TV-PG", GUIDANCE), ("TV-14", 14), ("TV-MA", 17)]),
    // Canadian Broadcast Standards Council, and Quebec's with the numbers from 8+ to 16+. C is for children below 8.
    ("CA", &[("C", 0), ("G", 0), ("C8", 8), ("PG", GUIDANCE), ("14+", 14), ("18+", 18),
             ("8+", 8), ("13+", 13), ("16+", 16)]),
    // Australian Classification, and P and C for what is made for children: before school, and from 5 on.
    ("AU", &[("P", 0), ("C", 5), ("G", 0), ("PG", GUIDANCE), ("M", 15), ("MA 15+", 15), ("AV 15+", 15),
             ("R 18+", 18), ("X 18+", 18)]),
    // Broadcasting Standards Authority
    ("NZ", &[("G", 0), ("PG", GUIDANCE), ("M", 16), ("16", 16), ("18", 18)]),
    // Arcom
    ("FR", &[("10", 10), ("12", 12), ("16", 16), ("18", 18)]),
    // Comisión Nacional de los Mercados y la Competencia. ERI is made for children, and 10 and 13 are from before 2015.
    ("ES", &[("ERI", 0), ("TP", 0), ("7", 7), ("10", 10), ("12", 12), ("13", 13), ("16", 16), ("18", 18)]),
    // As for films. BA, for children with an adult, says no age.
    ("IT", &[("T", 0), ("VM12", 12), ("VM14", 14), ("VM18", 18)]),
    // Mediemyndigheten: "from 7 years"
    ("SE", &[("Btl", 0), ("Från 7 år", 7), ("Från 11 år", 11), ("Från 15 år", 15)]),
];

/// Countries with the same ratings for series as for films.
const AS_FILMS: [&str; 7] = ["GB", "DE", "NL", "NO", "DK", "FI", "BR"];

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
            Some((is_in_cinemas, read(&SYSTEMS, country, release.rating)?))
        });
        // What cinemas had to go by comes first: the rest is often rated by whoever sells it. Of several the
        // strictest, because nobody knows which one the owner's file is.
        known.max().map(|(_, age)| age)
    };
    there(country).or_else(|| there(ELSEWHERE))
}

/// The age a series is for, in the same way. `ratings`: each with its country.
pub fn age_of_series(country: &str, ratings: &[(&str, &str)]) -> Option<u8> {
    let there = |country: &str| {
        let systems = if AS_FILMS.contains(&country) {
            &SYSTEMS[..]
        } else {
            &SERIES[..]
        };
        // TMDb has Quebec as `CA-QC`.
        let here = ratings
            .iter()
            .filter(|(of, _)| of.split('-').next() == Some(country));
        here.filter_map(|(_, rating)| read(systems, country, rating))
            .max()
    };
    there(country).or_else(|| there(ELSEWHERE))
}

fn read(systems: &[(&str, Ages)], country: &str, rating: &str) -> Option<u8> {
    // People type them in: `MA15+`, `MA 15+`, `-12` and `12`.
    let plain = |text: &str| {
        let kept = text.chars().filter(|c| c.is_alphanumeric());
        kept.collect::<String>().to_uppercase()
    };
    let (_, ages) = systems.iter().find(|(of, _)| *of == country)?;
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
        for systems in [&SYSTEMS[..], &SERIES] {
            for (country, ages) in systems {
                for (name, age) in *ages {
                    assert!(*age <= 18, "{country} {name}");
                    let read = read(systems, country, name);
                    assert_eq!(read, Some(*age), "{country} {name}");
                }
            }
        }
    }

    #[test]
    fn series_have_ratings_of_their_own() {
        for (country, ratings, expected) in [
            ("US", &[("US", "TV-MA")][..], Some(17)),
            ("US", &[("US", "TV-Y7-FV")], Some(7)),
            // Not the one for films, and nothing about age.
            ("US", &[("US", "R")], None),
            ("US", &[("US", "NR"), ("GB", "15")], None),
            ("DE", &[("US", "TV-MA"), ("DE", "12")], Some(12)),
            ("DE", &[("DE", ""), ("US", "TV-14")], Some(14)),
            ("SE", &[("SE", "Från 11 år"), ("US", "TV-MA")], Some(11)),
            // Quebec is stricter with this one.
            ("CA", &[("CA", "PG"), ("CA-QC", "13+")], Some(13)),
            // The same letter means something else elsewhere, and for films.
            ("CA", &[("CA", "C")], Some(0)),
            ("AU", &[("AU", "C")], Some(5)),
            ("AU", &[("AU", "av15+")], Some(15)),
            // Neither has any for series in the table.
            ("JP", &[("JP", "G"), ("US", "TV-14")], Some(14)),
            ("JP", &[("JP", "G")], None),
            ("US", &[], None),
        ] {
            let found = age_of_series(country, ratings);
            assert_eq!(found, expected, "{country} {ratings:?}");
        }
    }
}
