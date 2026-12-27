//! SubRip, WebVTT and Advanced SubStation Alpha.

use crate::i18n::t;
use anyhow::{Result, ensure};
use std::path::Path;

#[derive(Debug, PartialEq)]
pub struct Cue {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    /// ASS and WebVTT files may name the speaker.
    pub speaker: Option<String>,
}

pub fn load(path: &Path) -> Result<Vec<Cue>> {
    let text = decode(&std::fs::read(path)?);
    let cues = parse(&text);
    ensure!(!cues.is_empty(), t("No subtitles were found in this file"));
    Ok(cues)
}

fn decode(bytes: &[u8]) -> String {
    let utf16 = |to: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| to(*b))
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xff, 0xfe, ..] => utf16(u16::from_le_bytes),
        [0xfe, 0xff, ..] => utf16(u16::from_be_bytes),
        _ => {
            if let Ok(text) = std::str::from_utf8(bytes) {
                return text.to_string();
            }
            const BROKEN: char = '\u{fffd}';
            let text = String::from_utf8_lossy(bytes);
            let broken = text.matches(BROKEN).count();
            let intact = text.chars().filter(|c| !c.is_ascii()).count() - broken;
            // Older Czech files are in Windows-1250. A few bad bytes do not make one.
            if broken > intact {
                return encoding_rs::WINDOWS_1250.decode(bytes).0.into_owned();
            }
            text.into_owned()
        }
    }
}

pub fn parse(text: &str) -> Vec<Cue> {
    // Some Windows programs end lines with \r\r\n. Files that were joined into one keep
    // the mark each of them started with.
    let text = text
        .replace('\u{feff}', "")
        .replace("\r\r\n", "\n")
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut cues = if text.contains("[Events]") {
        parse_ass(&text)
    } else {
        parse_srt(&text)
    };
    cues.retain(|c| c.end_ms > c.start_ms && !c.text.is_empty());
    cues.sort_by_key(|c| c.start_ms);
    cues
}

/// Both sides of the arrow between two times. A mistyped `->` has to stand between real ones.
fn timing(line: &str) -> Option<(&str, &str)> {
    let is_time =
        |text: &str| text.contains(':') && text.contains([',', '.']) && parse_time(text).is_some();
    line.split_once("-->").or_else(|| {
        line.split_once("->")
            .filter(|(start, end)| is_time(start) && is_time(end))
    })
}

fn parse_srt(text: &str) -> Vec<Cue> {
    let vtt = text.starts_with("WEBVTT");
    let is_number = |l: &str| !l.is_empty() && l.bytes().all(|b| b.is_ascii_digit());
    // Blank lines may hold spaces, or be missing before the number of the next cue.
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let is_timing = |index: usize| lines.get(index).is_some_and(|l| timing(l).is_some());
    let mut text = String::new();
    for (index, line) in lines.iter().enumerate() {
        if is_number(line) && is_timing(index + 1) {
            text.push('\n');
        }
        // SubRip texts may have blank lines too. Only the next cue ends them.
        if line.is_empty() && !vtt {
            // The first line of a blank stretch has decided for all of it.
            if index > 0 && lines[index - 1].is_empty() {
                continue;
            }
            let mut rest = (index..lines.len()).filter(|i| !lines[*i].is_empty());
            // Whatever stands right above a timing is the name of that cue.
            let next = rest.next().is_some_and(|i| {
                is_timing(i)
                    || is_timing(i + 1)
                    || is_number(lines[i]) && rest.next().is_some_and(is_timing)
            });
            if !next {
                continue;
            }
        }
        text.push_str(line);
        text.push('\n');
    }
    let mut cues = Vec::new();
    for block in text.split("\n\n") {
        let mut lines = block.lines().skip_while(|l| timing(l).is_none());
        let Some((start, end)) = lines.next().and_then(timing) else {
            continue;
        };
        // WebVTT may put positioning settings after the end time.
        let end = end.split_whitespace().next().unwrap_or("");
        if let (Some(start_ms), Some(end_ms)) = (parse_time(start), parse_time(end)) {
            let body = lines.collect::<Vec<_>>().join(" ");
            let mut text = strip_between(&strip_between(&body, '<', '>'), '{', '}');
            let mut speaker = None;
            if vtt {
                text = unescape(&text).trim().to_string();
                speaker = voice(&body);
            }
            cues.push(Cue {
                start_ms,
                end_ms,
                text,
                speaker,
            });
        }
    }
    cues
}

/// The name in a cue that starts with `<v Name>` or `<v.class Name>`.
fn voice(body: &str) -> Option<String> {
    let (tag, _) = body.strip_prefix("<v")?.split_once('>')?;
    let (class, name) = tag.split_once(char::is_whitespace)?;
    let name = unescape(name).trim().to_string();
    ((class.is_empty() || class.starts_with('.')) && !name.is_empty()).then_some(name)
}

/// The character codes WebVTT defines. `&amp;` goes last so nothing is decoded twice.
fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&lrm;", "")
        .replace("&rlm;", "")
        .replace("&amp;", "&")
}

/// The text without its `{...}` tags. `\p1` and up switch to drawing, until `\p0`:
/// what stands in between is a shape, not speech.
fn spoken(body: &str) -> String {
    let mut result = String::new();
    let mut rest = body;
    let mut drawing = false;
    while let Some(start) = rest.find('{') {
        let Some(length) = rest[start..].find('}') else {
            break;
        };
        if !drawing {
            result.push_str(&rest[..start]);
        }
        let scale = rest[start..start + length]
            .split("\\p")
            .skip(1)
            .filter_map(|tag| tag.chars().next()?.to_digit(10))
            .last();
        drawing = scale.map_or(drawing, |scale| scale > 0);
        rest = &rest[start + length + 1..];
    }
    if !drawing {
        result.push_str(rest);
    }
    result
}

fn parse_ass(text: &str) -> Vec<Cue> {
    let events = text.split("[Events]").nth(1).unwrap_or("");
    let mut columns: Vec<String> = Vec::new();
    let mut cues = Vec::new();
    for line in events.lines() {
        if let Some(format) = line.strip_prefix("Format:") {
            columns = format.split(',').map(|c| c.trim().to_lowercase()).collect();
        } else if let Some(dialogue) = line.strip_prefix("Dialogue:") {
            let values: Vec<&str> = dialogue.splitn(columns.len().max(1), ',').collect();
            let get = |name: &str| {
                let index = columns.iter().position(|c| c == name)?;
                values.get(index).map(|v| v.trim())
            };
            let (Some(start), Some(end), Some(body)) = (get("start"), get("end"), get("text"))
            else {
                continue;
            };
            if let (Some(start_ms), Some(end_ms)) = (parse_time(start), parse_time(end)) {
                let body = spoken(body);
                let body = body
                    .replace("\\N", " ")
                    .replace("\\n", " ")
                    .replace("\\h", " ");
                cues.push(Cue {
                    start_ms,
                    end_ms,
                    text: body.split_whitespace().collect::<Vec<_>>().join(" "),
                    speaker: get("name")
                        .or_else(|| get("actor"))
                        .filter(|n| !n.is_empty())
                        .map(str::to_string),
                });
            }
        }
    }
    cues
}

/// Parses `[[H:]MM:]SS[.,]fraction`.
pub fn parse_time(text: &str) -> Option<u64> {
    let text = text.trim().replace(',', ".");
    let (clock, fraction) = text.split_once('.').unwrap_or((&text, "0"));
    let mut seconds = 0u64;
    let parts: Vec<&str> = clock.split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    for part in parts {
        seconds = seconds
            .checked_mul(60)?
            .checked_add(part.trim().parse().ok()?)?;
    }
    if fraction.is_empty() || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let millis: u64 = format!("{fraction:0<3}")[..3].parse().ok()?;
    seconds.checked_mul(1000)?.checked_add(millis)
}

/// `MM:SS.mmm`, or `H:MM:SS.mmm` from one hour on.
pub fn format_time(ms: u64) -> String {
    let (hours, minutes) = (ms / 3_600_000, ms / 60_000 % 60);
    let (seconds, millis) = (ms / 1000 % 60, ms % 1000);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}.{millis:03}")
    } else {
        format!("{minutes:02}:{seconds:02}.{millis:03}")
    }
}

fn strip_between(text: &str, open: char, close: char) -> String {
    let mut result = String::new();
    let mut rest = text;
    while let Some(start) = rest.find(open) {
        let Some(length) = rest[start..].find(close) else {
            break;
        };
        result.push_str(&rest[..start]);
        rest = &rest[start + length + close.len_utf8()..];
    }
    result.push_str(rest);
    result.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_round_trip() {
        for ms in [0, 999, 674_098, 3_600_000 + 61_005] {
            assert_eq!(parse_time(&format_time(ms)), Some(ms));
        }
        assert_eq!(parse_time("0:00:01.50"), Some(1500));
        assert_eq!(parse_time("abc"), None);
        assert_eq!(parse_time("1.ěš"), None);
        assert_eq!(parse_time("1:2:3:4"), None);
    }

    #[test]
    fn srt_and_vtt() {
        let srt = "1\r\n00:00:01,000 --> 00:00:02,500\r\n<i>Ahoj</i>\r\nsvěte\r\n\r\n2\r\n00:00:03,000 --> 00:00:04,000\r\n2 < 3\r\n";
        let cues = parse(srt);
        assert_eq!(cues.len(), 2);
        assert_eq!((cues[0].start_ms, cues[0].end_ms), (1000, 2500));
        assert_eq!(cues[0].text, "Ahoj světe");
        assert_eq!(cues[1].text, "2 < 3");
        let vtt = "WEBVTT\n\n00:01.000 --> 00:02.000 align:start\nHi\n";
        assert_eq!(parse(vtt)[0].end_ms, 2000);
    }

    #[test]
    fn ass_with_speaker_and_commas() {
        let ass = "[Script Info]\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:02.00,Main,Hori,0,0,0,,{\\an8}Hello, there\\Nyou\n";
        assert_eq!(
            parse(ass),
            [Cue {
                start_ms: 1000,
                end_ms: 2000,
                text: "Hello, there you".into(),
                speaker: Some("Hori".into())
            }]
        );
    }

    #[test]
    fn older_czech_files_keep_their_letters() {
        let windows = b"P\xf8\xedli\x9a \x9elu\x9dou\xe8k\xfd k\xf9\xf2";
        assert_eq!(decode(windows), "Příliš žluťoučký kůň");
        // This letter may be in a file for real.
        assert_eq!(decode("Don\u{fffd}t go".as_bytes()), "Don\u{fffd}t go");
        // One bad byte in UTF-8 costs one letter, not all of them.
        let mut damaged = "žluťoučký kůň ".as_bytes().to_vec();
        damaged.push(0xc5);
        assert_eq!(decode(&damaged), "žluťoučký kůň \u{fffd}");
    }

    #[test]
    fn untidy_srt_keeps_every_cue() {
        let first = "1\n00:00:01,000 --> 00:00:02,000\nAhoj\n";
        let second = "2\n00:00:03,000 --> 00:00:04,000\nSvěte\n";
        for between in ["\n", " \n", ""] {
            let cues = parse(&format!("{first}{between}{second}"));
            let texts: Vec<_> = cues.iter().map(|c| c.text.as_str()).collect();
            assert_eq!(texts, ["Ahoj", "Světe"], "{between:?}");
        }
        for name in ["2.", "line-2", "2\u{200b}", "\u{feff}1"] {
            let cues = parse(&format!("{first}\n{}", second.replacen('2', name, 1)));
            let texts: Vec<_> = cues.iter().map(|c| c.text.as_str()).collect();
            assert_eq!(texts, ["Ahoj", "Světe"], "{name:?}");
        }
        let mistyped = format!("{first}\n{second}").replace("-->", "->");
        assert_eq!(parse(&mistyped).len(), 2);
        let doubled = format!("{first}\n{second}").replace('\n', "\r\r\n");
        assert_eq!(parse(&doubled).len(), 2);
    }

    #[test]
    fn blank_lines_in_srt_texts_are_dropped() {
        let texts = |body: &str| {
            let first = format!("1\n00:00:01,000 --> 00:00:02,000\n{body}");
            let cues = parse(&format!(
                "{first}\n\n2\n00:00:03,000 --> 00:00:04,000\nDalší\n \n"
            ));
            cues.into_iter().map(|c| c.text).collect::<Vec<_>>()
        };
        for body in ["První\n \nDruhý", "První\n\nDruhý", " \nPrvní\nDruhý\n"] {
            assert_eq!(texts(body), ["První Druhý", "Další"], "{body:?}");
        }
        assert_eq!(texts("Rok\n\n1984"), ["Rok 1984", "Další"]);
        assert_eq!(texts(""), ["Další"]);
    }

    #[test]
    fn many_blank_lines_take_no_time() {
        let cue = "1\n00:00:01,000 --> 00:00:02,000\nAhoj\n";
        let started = std::time::Instant::now();
        assert_eq!(parse(&format!("{cue}{}", "\n".repeat(300_000))).len(), 1);
        assert!(started.elapsed().as_secs() < 3);
    }

    #[test]
    fn vtt_names_and_codes() {
        let cue =
            "00:01.000 --> 00:02.000\n<v.loud Tom &amp; Jerry>Tom &amp;lt; &lt;3&nbsp;ok</v>\n";
        let cues = parse(&format!("WEBVTT\n\nNOTE by me\n\nintro\n{cue}"));
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].text, "Tom &lt; <3 ok");
        assert_eq!(cues[0].speaker.as_deref(), Some("Tom & Jerry"));
        let cues = parse("1\n00:00:01,000 --> 00:00:02,000\n<v A>a &amp; b\n");
        assert_eq!(
            (cues[0].text.as_str(), &cues[0].speaker),
            ("a &amp; b", &None)
        );
    }

    #[test]
    fn ass_drawings_are_not_lines() {
        let line = |text: &str| format!("Dialogue: 0:00:01.00,0:00:02.00,{text}\n");
        let drawing = line(r"{\an7\p1}m 0 0 l 100 0 100 100{\p0}");
        let spoken = line(r"{\pos(1,2)\pbo1}Ahoj");
        let cues = parse(&format!(
            "[Events]\nFormat: Start, End, Text\n{drawing}{spoken}"
        ));
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].text, "Ahoj");

        let both = line(r"{\an7\p1}m 0 0 l 1 1{\p0} Text{\p2}m 5 5");
        let plain = line(r"Cesta C:\p1");
        let cues = parse(&format!(
            "[Events]\nFormat: Start, End, Text\n{both}{plain}"
        ));
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "Text");
        assert_eq!(cues[1].text, r"Cesta C:\p1");
    }
}
