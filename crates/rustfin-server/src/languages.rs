//! Languages: one way to write each, whatever a film's file or the name of a file calls it.

use isolang::Language;

/// What `isolang` doesn't know: the second codes of ISO 639-2, and two old ones that are still in films.
const OTHER_CODES: [(&str, &str); 22] = [
    ("alb", "sq"),
    ("arm", "hy"),
    ("baq", "eu"),
    ("bur", "my"),
    ("chi", "zh"),
    ("cze", "cs"),
    ("dut", "nl"),
    ("fre", "fr"),
    ("geo", "ka"),
    ("ger", "de"),
    ("gre", "el"),
    ("ice", "is"),
    ("mac", "mk"),
    ("mao", "mi"),
    ("may", "ms"),
    ("per", "fa"),
    ("rum", "ro"),
    ("scc", "sr"),
    ("scr", "hr"),
    ("slo", "sk"),
    ("tib", "bo"),
    ("wel", "cy"),
];

/// And names that people use, where ISO 639 has a longer one.
const OTHER_NAMES: [(&str, &str); 9] = [
    ("brazilian portuguese", "pt-BR"),
    ("cantonese", "yue"),
    // As people write it, though LA is Laos.
    ("es-la", "es-419"),
    ("farsi", "fa"),
    ("filipino", "fil"),
    ("greek", "el"),
    ("latin american spanish", "es-419"),
    ("malay", "ms"),
    ("mandarin", "zh"),
];

/// A language as `Intl.DisplayNames` in a browser takes it, such as `en`, `fil` or `pt-BR`. From a code with two or
/// three letters, also with a script or a country behind it, or from its English name. None: unknown, or no language.
///
/// Many short words are the code of some language, such as `car` and `max`. So give it only the part of a file's name
/// where a language belongs.
pub fn read(text: &str) -> Option<String> {
    let text = text.trim();
    let named = |(name, _): &&(&str, &str)| text.eq_ignore_ascii_case(name);
    if let Some((_, code)) = OTHER_NAMES.iter().find(named) {
        return Some((*code).to_owned());
    }
    let mut parts = text.split(['-', '_']);
    let first = parts.next()?.to_ascii_lowercase();
    let Some(mut code) = base(&first) else {
        return by_name(text);
    };
    let (mut has_script, mut has_country) = (false, false);
    for part in parts {
        let is_letters = part.bytes().all(|c| c.is_ascii_alphabetic());
        let is_digits = part.bytes().all(|c| c.is_ascii_digit());
        match part.len() {
            4 if is_letters && !has_script && !has_country => {
                has_script = true;
                code += &format!(
                    "-{}{}",
                    part[..1].to_ascii_uppercase(),
                    part[1..].to_ascii_lowercase()
                );
            }
            2 if is_letters && !has_country => {
                has_country = true;
                code += &format!("-{}", part.to_ascii_uppercase());
            }
            3 if is_digits && !has_country => {
                has_country = true;
                code += &format!("-{part}");
            }
            _ => {}
        }
    }
    Some(code)
}

/// How well a language fits the one someone wants: 0 is the same, 1 the same but for its country or script, such as
/// `pt` and `pt-BR`. None: it is another one.
pub fn fit(is: Option<&str>, wanted: &str) -> Option<u8> {
    let is = is?;
    let base = |code: &str| code.split('-').next().map(str::to_owned);
    if is == wanted {
        Some(0)
    } else {
        (base(is) == base(wanted)).then_some(1)
    }
}

fn base(code: &str) -> Option<String> {
    if let Some((_, code)) = OTHER_CODES.iter().find(|(other, _)| code == *other) {
        return Some((*code).to_owned());
    }
    let language = Language::from_639_1(code).or_else(|| Language::from_639_3(code));
    language.and_then(short)
}

/// Only of languages with a code of two letters: there are thousands, and many are called like a common word.
fn by_name(name: &str) -> Option<String> {
    let name = name.to_owned();
    let mut found = Language::match_names(move |is| is.eq_ignore_ascii_case(&name));
    found.find_map(|language| language.to_639_1().map(str::to_owned))
}

fn short(language: Language) -> Option<String> {
    let code = language.to_639_3();
    // "Uncoded", "several", "undetermined" and "none".
    if ["mis", "mul", "und", "zxx"].contains(&code) {
        return None;
    }
    Some(language.to_639_1().unwrap_or(code).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_is_written_as_browsers_take_it() {
        for (text, expected) in [
            ("en", "en"),
            ("eng", "en"),
            ("ENG", "en"),
            ("English", "en"),
            (" english ", "en"),
            ("deu", "de"),
            ("ger", "de"),
            ("fre", "fr"),
            ("dut", "nl"),
            ("chi", "zh"),
            ("scr", "hr"),
            ("nob", "nb"),
            ("hi", "hi"),
            ("fil", "fil"),
            ("Filipino", "fil"),
            ("Greek", "el"),
            ("pt-BR", "pt-BR"),
            ("pt_br", "pt-BR"),
            ("por-BR", "pt-BR"),
            ("Brazilian Portuguese", "pt-BR"),
            ("es-419", "es-419"),
            ("zh-hant", "zh-Hant"),
            ("zho-Hant-TW", "zh-Hant-TW"),
            ("en-x-private", "en"),
        ] {
            assert_eq!(read(text).as_deref(), Some(expected), "{text}");
        }
        for text in [
            "",
            "-",
            "und",
            "mul",
            "mis",
            "zxx",
            "qaa",
            "xx",
            "e",
            "engl",
            "Commentary",
            // It is a language, but in the name of a file it is a word.
            "Even",
            "\u{e9}n",
            "\u{65e5}\u{672c}\u{8a9e}",
        ] {
            assert_eq!(read(text), None, "{text}");
        }
        // What a person has is read again.
        for code in OTHER_CODES
            .iter()
            .chain(&OTHER_NAMES)
            .map(|(_, code)| *code)
        {
            assert_eq!(read(code).as_deref(), Some(code));
        }
    }
}
