//! English and Czech.
//!
//! The English text is the key. A text without a translation shows in English, and
//! a test in the app crate fails if any is missing.

use std::{
    collections::HashMap,
    fmt::Display,
    io::{self, ErrorKind},
    sync::{
        LazyLock,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    English,
    Czech,
}

static CZECH: AtomicBool = AtomicBool::new(false);
static TABLE: LazyLock<HashMap<&str, &str>> =
    LazyLock::new(|| CS.iter().map(|(en, cs)| (*en, glue(cs))).collect());

/// Keeps one-letter words such as "v" and "a" on the same line as the next word.
fn glue(text: &str) -> &'static str {
    let mut out = String::new();
    for word in text.split_inclusive(' ') {
        let bare = word.trim_start_matches(['„', '(']).trim_end_matches(' ');
        let alone = bare.chars().count() == 1 && bare.chars().all(char::is_alphabetic);
        match word.strip_suffix(' ') {
            Some(word) if alone => {
                out.push_str(word);
                out.push('\u{a0}');
            }
            _ => out.push_str(word),
        }
    }
    out.leak()
}

pub fn set_language(language: Language) {
    CZECH.store(language == Language::Czech, Ordering::Relaxed);
}

pub fn language() -> Language {
    if CZECH.load(Ordering::Relaxed) {
        Language::Czech
    } else {
        Language::English
    }
}

/// Czech for Czech and Slovak systems, English for all others.
pub fn from_locale(locale: &str) -> Language {
    match locale.get(..2) {
        Some("cs" | "sk") => Language::Czech,
        _ => Language::English,
    }
}

pub fn czech(text: &str) -> Option<&'static str> {
    TABLE.get(text).copied()
}

pub fn t(text: &'static str) -> &'static str {
    match language() {
        Language::Czech => czech(text).unwrap_or(text),
        Language::English => text,
    }
}

/// Translates, then puts each value in place of the next `{}`.
pub fn tf(text: &'static str, values: &[&dyn Display]) -> String {
    let mut parts = t(text).split("{}");
    let mut out = parts.next().unwrap_or_default().to_string();
    for (index, part) in parts.enumerate() {
        if let Some(value) = values.get(index) {
            out.push_str(&value.to_string());
        }
        out.push_str(part);
    }
    out
}

/// An error with everything that led to it. The system describes the common ones only in
/// its own language or in English.
pub fn describe(error: &anyhow::Error) -> String {
    let causes = error.chain().map(|cause| {
        let system = cause.downcast_ref::<io::Error>();
        match system
            .filter(|e| e.raw_os_error().is_some())
            .map(io::Error::kind)
        {
            Some(ErrorKind::PermissionDenied) => t("Permission denied").into(),
            Some(ErrorKind::StorageFull) => t("The disk is full").into(),
            Some(ErrorKind::ReadOnlyFilesystem) => t("The disk is read-only").into(),
            Some(ErrorKind::NotFound) => t("The file or folder does not exist").into(),
            _ => cause.to_string(),
        }
    });
    causes.collect::<Vec<_>>().join(": ")
}

#[derive(Clone, Copy)]
pub enum Noun {
    Line,
    Character,
    Second,
}

/// `1 line`, `404 lines`; in Czech `1 replika`, `2 repliky`, `404 replik`.
pub fn count(number: usize, noun: Noun) -> String {
    let word = match (language(), noun) {
        (Language::English, noun) => {
            let word = match noun {
                Noun::Line => "line",
                Noun::Character => "character",
                Noun::Second => "second",
            };
            return format!("{number} {word}{}", if number == 1 { "" } else { "s" });
        }
        (Language::Czech, Noun::Line) => ["replika", "repliky", "replik"],
        (Language::Czech, Noun::Character) => ["postava", "postavy", "postav"],
        (Language::Czech, Noun::Second) => ["sekunda", "sekundy", "sekund"],
    };
    let form = match number {
        1 => 0,
        2..=4 => 1,
        _ => 2,
    };
    format!("{number} {}", word[form])
}

/// A number with two decimals and the language's decimal mark.
pub fn decimal(number: f64) -> String {
    let text = format!("{number:.2}");
    match language() {
        Language::Czech => text.replace('.', ","),
        Language::English => text,
    }
}

/// A whole percentage, `50%` or in Czech `50 %`.
pub fn percent(fraction: f64) -> String {
    let space = match language() {
        Language::Czech => "\u{a0}",
        Language::English => "",
    };
    format!("{:.0}{space}%", fraction * 100.)
}

/// How long ago something was, given in minutes.
pub fn ago(minutes: u64) -> String {
    let (hours, days) = (minutes / 60, minutes / 1440);
    match (minutes, hours) {
        (0, _) => t("just now").into(),
        (_, 0) => tf("{} min ago", &[&minutes]),
        (_, 1..24) => tf("{} h ago", &[&hours]),
        _ if days == 1 => t("yesterday").into(),
        _ => tf("{} days ago", &[&days]),
    }
}

#[rustfmt::skip]
const CS: &[(&str, &str)] = &[
    // Shell
    ("Home", "Domů"),
    ("Editor", "Editor"),
    ("Studio", "Studio"),
    ("Settings", "Nastavení"),
    ("Collapse sidebar", "Sbalit panel"),
    ("Expand sidebar", "Rozbalit panel"),
    ("Dismiss", "Zavřít"),
    ("Cancel", "Zrušit"),
    ("Save", "Uložit"),
    ("Delete", "Smazat"),
    ("Export", "Exportovat"),
    ("Copy", "Kopírovat"),
    ("Cut", "Vyjmout"),
    ("Paste", "Vložit"),
    ("Select all", "Vybrat vše"),
    ("Copied", "Zkopírováno"),
    ("The file dialog could not be opened: {}", "Dialog pro výběr souboru se nepodařilo otevřít: {}"),

    // Home
    ("Welcome back, {}", "Vítej zpět, {}"),
    ("Continue on your work", "Pokračuj ve své práci"),
    ("Continue your dubbing", "Pokračuj v dabování"),
    ("No projects yet", "Zatím žádné projekty"),
    ("Turn a video into something people can dub: mark each line, who says it and when.",
     "Udělej z videa něco, co se dá dabovat: označ každou repliku, kdo ji říká a kdy."),
    ("Open the editor", "Otevřít editor"),
    ("Nothing to dub yet", "Zatím není co dabovat"),
    ("Bring a dub pack into the studio and it will show up here.",
     "Otevři ve studiu dabingový balíček a objeví se tady."),
    ("Open the studio", "Otevřít studio"),
    ("Delete project", "Smazat projekt"),
    ("Delete project?", "Smazat projekt?"),
    ("“{}” will be deleted for good. Packs you exported and your original video are kept.",
     "„{}“ se nenávratně smaže. Exportované balíčky a tvoje původní video zůstanou."),
    ("Remove from this list", "Odebrat ze seznamu"),
    ("Could not update the list: {}", "Seznam se nepodařilo upravit: {}"),
    ("Could not delete the project: {}", "Projekt se nepodařilo smazat: {}"),
    ("just now", "právě teď"),
    ("{} min ago", "před {} min"),
    ("{} h ago", "před {} h"),
    ("yesterday", "včera"),
    ("{} days ago", "před {} dny"),

    // Studio
    ("Bring a dub pack", "Otevři dabingový balíček"),
    ("Open a Trackcast pack (.tcast) or a Choicer Voicer pack (.zip), or drop one here. Its SHA-256 code is how a session makes sure everyone has the same file.",
     "Otevři balíček Trackcast (.tcast) nebo Choicer Voicer (.zip), nebo ho sem přetáhni. Podle kódu SHA-256 se pozná, že mají všichni stejný soubor."),
    ("Import pack", "Importovat balíček"),
    ("Import another pack", "Importovat jiný balíček"),
    ("Checking the pack…", "Kontroluji balíček…"),
    ("Close pack", "Zavřít balíček"),
    ("By {}", "Autorství: {}"),
    ("SHA-256 · everyone in a session needs a file with this code",
     "SHA-256 · všichni ve studiu potřebují soubor s tímto kódem"),
    ("Host a session", "Založit dabování"),
    ("Join a session", "Připojit se k dabování"),
    ("{} is not a pack file. The studio needs a .tcast or .zip.",
     "{} není balíček. Studio potřebuje soubor .tcast nebo .zip."),
    ("{} was moved or deleted.", "Soubor {} byl přesunut nebo smazán."),
    ("Could not save your dubbings: {}", "Seznam dabování se nepodařilo uložit: {}"),
    ("Open dub pack", "Otevřít dabingový balíček"),

    ("Dub together",
     "Dabovat společně"),
    ("Reconnecting…",
     "Znovu se připojuji…"),
    ("Connecting…",
     "Připojuji se…"),
    ("In a session",
     "Dabujete společně"),
    ("{} of {} recorded",
     "Nahráno {} z {}"),
    ("Leave the session first.",
     "Nejdřív odejdi ze společného dabování."),
    ("Leave the session before you open another pack.",
     "Než otevřeš jiný balíček, odejdi ze společného dabování."),
    ("Recording",
     "Nahrává se"),
    ("Get ready",
     "Připrav se"),
    ("{} speaks this character.",
     "Tuhle postavu mluví {}."),
    ("Joining took too long. Restart Trackcast and try again.",
     "Připojování trvalo moc dlouho. Restartuj Trackcast a zkus to znovu."),
    ("The host was found but does not answer. Ask them to start a new session.",
     "Hostitel se našel, ale neodpovídá. Ať založí nové společné dabování."),
    ("Take character",
     "Vzít si postavu"),
    ("Characters can be changed once you are connected to the host.",
     "Postavy půjdou měnit, až budeš ve spojení s hostitelem."),
    ("Recordings on their way to the host: {}. Give the character back after that.",
     "Nahrávky na cestě k hostiteli: {}. Postavu vrať až potom."),
    ("Take this character to record its lines.",
     "Aby šly nahrávat její repliky, vezmi si tuhle postavu."),
    ("Recorded by {}",
     "Nahrál(a) {}"),
    ("Recorded",
     "Nahráno"),
    ("Not recorded yet",
     "Zatím nenahráno"),
    ("Play the film",
     "Přehrát film"),
    ("Delete recording",
     "Smazat nahrávku"),
    ("Delete this recording?",
     "Smazat tuhle nahrávku?"),
    ("The original will be heard again until somebody records this line.",
     "Dokud repliku někdo nenahraje, bude zase slyšet originál."),
    ("Stop",
     "Zastavit"),
    ("Record",
     "Nahrát"),
    ("Record (in the studio)",
     "Nahrávat (ve studiu)"),
    ("Characters",
     "Postavy"),
    ("Lines",
     "Repliky"),
    ("All",
     "Všechny"),
    ("Mine",
     "Moje"),
    ("Take a character, and its lines show up here.",
     "Vezmi si postavu a její repliky se objeví tady."),
    ("Take",
     "Vzít si"),
    ("Give back",
     "Vrátit"),
    ("Take over",
     "Převzít"),
    ("Set free",
     "Uvolnit"),
    ("Free",
     "Volná"),
    ("Close",
     "Zavřít"),
    ("End session",
     "Ukončit dabování"),
    ("Leave session",
     "Odejít"),
    ("Start a session",
     "Založit"),
    ("Join",
     "Připojit"),
    ("You",
     "Ty"),
    ("Opening the pack…",
     "Otevírám balíček…"),
    ("Open a Trackcast pack (.tcast) or a Choicer Voicer pack (.zip), or drop one here.",
     "Otevři balíček Trackcast (.tcast) nebo Choicer Voicer (.zip), nebo ho sem přetáhni."),
    ("Choose who you are",
     "Vyber si, kdo jsi"),
    ("Take one character, or all of them.",
     "Vezmi si jednu postavu, nebo klidně všechny."),
    ("Record your lines",
     "Nahraj své repliky"),
    ("The film plays, counts you in and listens. Try again as often as you like.",
     "Film se přehrává, odpočítá začátek a poslouchá. Zkoušej to znovu, jak dlouho chceš."),
    ("This line is too long to be recorded in one go.",
     "Tahle replika je na jedno nahrání moc dlouhá."),
    ("The microphone was disconnected.",
     "Mikrofon se odpojil."),
    ("Nothing was heard. Check the microphone in the settings, and that Trackcast may use it.",
     "Nic nebylo slyšet. Zkontroluj mikrofon v nastavení a jestli ho Trackcast smí používat."),
    ("Could not save the recording: {}",
     "Nahrávku se nepodařilo uložit: {}"),
    ("Here now: {}",
     "Nově tu je: {}"),
    ("The connection was lost. Trying again…",
     "Spojení se přerušilo. Zkouším to znovu…"),
    ("Record at least one line first.",
     "Nejdřív nahraj aspoň jednu repliku."),
    ("This is the original video. Choose another name.",
     "Tohle je původní video. Zvol jiný název."),
    ("Delete dubbing?",
     "Smazat dabování?"),
    ("“{}” will be deleted for good, with everything recorded for it. Recorded lines: {}. The pack file and videos you exported are kept.",
     "„{}“ se nenávratně smaže i se vším, co je k němu nahrané. Nahrané repliky: {}. Soubor s balíčkem a exportovaná videa zůstanou."),
    ("No microphone was found",
     "Nenašel se žádný mikrofon"),
    ("The microphone could not be used",
     "Mikrofon nejde použít"),
    ("The recording could not be read",
     "Nahrávku se nepodařilo přečíst"),
    ("The recording is too long",
     "Nahrávka je příliš dlouhá"),
    ("The folder does not exist",
     "Složka neexistuje"),
    ("The host has a different pack file. Ask them for theirs and open it first.",
     "Hostitel má jiný soubor s balíčkem. Řekni si o ten jeho a nejdřív ho otevři."),
    ("The host has another version of Trackcast.",
     "Hostitel má jinou verzi Trackcastu."),
    ("The session is full.",
     "Už je tu plno."),
    ("The host did not let you in.",
     "Hostitel tě nepustil dovnitř."),
    ("The session could not be opened on this computer",
     "Společné dabování se na tomto počítači nepodařilo založit"),
    ("The connection to the host was lost.",
     "Spojení s hostitelem se přerušilo."),
    ("The host has ended the session.",
     "Hostitel dabování ukončil."),
    ("Where sound is played",
     "Kde se přehrává zvuk"),
    ("Volume of the video",
     "Hlasitost videa"),
    ("Microphone",
     "Mikrofon"),
    ("What the studio records with",
     "Čím studio nahrává"),
    ("Original under your lines",
     "Originál pod replikami"),
    ("How much of the video's own sound is left where a line was recorded",
     "Kolik zvuku videa zůstane tam, kde je nahraná replika"),
    ("Recordings come late by",
     "Nahrávky se zpožďují o"),
    ("Raise it if your voice is behind the picture, as with wireless headphones",
     "Zvyš to, když je hlas pozadu za obrazem, třeba u bezdrátových sluchátek"),
    ("Friends in a session see it",
     "Uvidí ho kamarádi při společném dabování"),
    ("Bring a pack, choose who you are and record your lines. Friends with the same file can join you with a short code.",
     "Otevři balíček, vyber si postavu a nahraj její repliky. Kamarádi se stejným souborem se můžou připojit pomocí krátkého kódu."),

    ("Such as K7P-4XQ-92T",
     "Třeba K7P-4XQ-92T"),
    ("One of you starts a session and gets a short code. The others type it in, and you are connected.",
     "Jeden z vás založí dabování a dostane krátký kód. Ostatní ho zadají a jste spojení."),
    ("You get a short code for your friends. Nothing has to be set up.",
     "Dostaneš krátký kód pro kamarády. Nic se nemusí nastavovat."),
    ("Type in the code of a friend. You need the same pack file they have.",
     "Zadej kód od kamaráda. Potřebuješ stejný soubor s balíčkem."),
    ("Session code",
     "Kód dabování"),
    ("Tell your friends this code",
     "Řekni kamarádům tenhle kód"),
    ("They can join from anywhere, for as long as the session is open.",
     "Můžou se připojit odkudkoli, dokud je dabování otevřené."),
    ("Connecting to the internet…",
     "Připojuji se k internetu…"),
    ("This code is not valid any more. Ask for the new one.",
     "Tenhle kód už neplatí. Řekni si o nový."),
    ("A session code looks like K7P-4XQ-92T.",
     "Kód dabování vypadá třeba takhle: K7P-4XQ-92T."),
    ("No session was found with this code. Check the code, and that the session is still open and both of you are online.",
     "S tímhle kódem se žádné dabování nenašlo. Zkontroluj kód, jestli je dabování pořád otevřené a jestli jste oba online."),

    ("Starts in {} s", "Začíná za {} s"),
    ("{} s left", "Zbývá {} s"),
    ("The line is over", "Replika skončila"),
    ("{} match", "Shoda {}"),
    ("How well the timing and loudness follow the original",
     "Jak dobře načasování a hlasitost sedí na originál"),

    ("Whole video",
     "Celé video"),
    ("Only the sound",
     "Jen zvuk"),
    ("Save the film with your voices, or only everything that is heard in it.",
     "Ulož film s vašimi hlasy, nebo jen všechno, co je v něm slyšet."),
    ("Lines that are not recorded yet: {}. The original will be heard there.",
     "Repliky, které ještě nejsou nahrané: {}. Bude v nich slyšet originál."),
    ("Nobody has taken yet: {}",
     "Zatím si nikdo nevzal: {}"),
    ("Some recordings are still on their way. Try again in a moment.",
     "Některé nahrávky jsou ještě na cestě. Zkus to za chvilku."),
    ("Leave without waiting",
     "Odejít bez čekání"),
    ("Not here now",
     "Teď tu není"),
    ("Friends can leave as soon as they are finished, and you keep their recordings. Only you have to stay.",
     "Kamarádi můžou odejít, jakmile mají hotovo, a jejich nahrávky ti zůstanou. Zůstat musíš jen ty."),
    ("Leaving as soon as the host has your last recordings: {}",
     "Odejdeš, jakmile dorazí tvoje poslední nahrávky: {}"),
    ("Recordings on their way to the host: {}",
     "Nahrávky na cestě k hostiteli: {}"),
    ("The host has everything you recorded, so you can leave whenever you are finished. With the same code you can come back for the lines of the others.",
     "Hostitel má všechno, co jsi nahrál(a), takže až budeš mít hotovo, můžeš odejít. Se stejným kódem se můžeš vrátit pro repliky ostatních."),
    ("You have left. The host has all of your recordings.",
     "Dabování jsi opustil(a). Hostitel má všechny tvoje nahrávky."),
    ("All of your lines are done, and the host has them. You can leave now.",
     "Všechny tvoje repliky jsou hotové a hostitel je má. Teď můžeš odejít."),
    ("Recordings that gave way to others: {}. The clock button at a line brings them back.",
     "Nahrávky, které ustoupily jiným: {}. Tlačítko s hodinami je u repliky vrátí zpátky."),
    ("Use the other recording",
     "Použít druhou nahrávku"),
    ("This pack is already open in another window of Trackcast.",
     "Tenhle balíček už je otevřený v jiném okně Trackcastu."),
    ("The pack has changed. Recordings taken over: {}. No longer fitting: {}.",
     "Balíček se změnil. Převzaté nahrávky: {}. Už nesedí: {}."),

    // Editor
    ("Start a dub", "Začni nový dabing"),
    ("Choose a video to start from scratch, or open a pack to keep editing it. You can also drop a file here.",
     "Vyber video a začni od nuly, nebo otevři balíček a pokračuj v úpravách. Soubor sem můžeš i přetáhnout."),
    ("New project", "Nový projekt"),
    ("Open pack", "Otevřít balíček"),
    ("Import subtitles", "Importovat titulky"),
    ("Use in studio", "Použít ve studiu"),
    ("Choose video", "Vybrat video"),
    ("Saving…", "Ukládám…"),
    ("Saved on this computer", "Uloženo v tomto počítači"),
    ("Could not save: {}", "Nepodařilo se uložit: {}"),
    ("Opening {}…", "Otevírám {}…"),
    ("Wait for the current task to finish, or cancel it.", "Počkej, až se dokončí aktuální úloha, nebo ji zruš."),
    ("The video is missing", "Video chybí"),
    ("The video could not be opened", "Video se nepodařilo otevřít"),
    ("It used to be at {}", "Bylo uložené tady: {}"),
    ("Find video", "Najít video"),
    ("The video's location is not valid", "Umístění videa není platné"),
    ("Play", "Přehrát"),
    ("Pause", "Pozastavit"),
    ("Audio: {}", "Zvuk: {}"),
    ("Add line here", "Přidat repliku"),
    ("Title", "Název"),
    ("Untitled dub", "Dabing bez názvu"),
    ("Author", "Autor"),
    ("Your name or group", "Tvoje jméno nebo skupina"),
    ("Previous line", "Předchozí replika"),
    ("Next line", "Další replika"),
    ("Delete line", "Smazat repliku"),
    ("Play line", "Přehrát repliku"),
    ("No line selected", "Není vybraná žádná replika"),
    ("Click a line on the timeline, or drag across an empty part of a track to make one.",
     "Klikni na repliku na časové ose, nebo vytvoř novou tažením po prázdném místě stopy."),
    ("Text", "Text"),
    ("What is said in this line?", "Co se v téhle replice říká?"),
    ("Start", "Začátek"),
    ("End", "Konec"),
    ("Start at the playhead", "Nastavit začátek na aktuální pozici"),
    ("End at the playhead", "Nastavit konec na aktuální pozici"),
    ("Character", "Postava"),
    ("A line has to last at least 0.1 seconds.", "Replika musí trvat aspoň 0,1 sekundy."),
    ("Timeline", "Časová osa"),
    ("Drag on an empty track to add a line", "Tažením po prázdné stopě přidáš repliku"),
    ("Original audio", "Původní zvuk"),
    ("Undo", "Zpět"),
    ("Redo", "Znovu"),
    ("Zoom in", "Přiblížit"),
    ("Zoom out", "Oddálit"),
    ("Show the whole timeline", "Ukázat celou časovou osu"),
    ("Play or pause", "Přehrát nebo pozastavit"),
    ("Back one second", "O sekundu zpět"),
    ("Forward one second", "O sekundu vpřed"),
    ("Save now", "Uložit hned"),
    ("Zoom at the mouse", "Přiblížit u myši"),
    ("{} + mouse wheel, or just the wheel over the times", "{} + kolečko myši, nad časy stačí samotné kolečko"),
    ("Move along the timeline", "Posunout časovou osu"),
    ("Shift + mouse wheel", "Shift + kolečko myši"),
    ("Click the button to change the keys", "Klávesy změníš kliknutím na tlačítko"),
    ("Space", "Mezerník"),
    ("Left arrow", "Šipka vlevo"),
    ("Right arrow", "Šipka vpravo"),
    ("Up arrow", "Šipka nahoru"),
    ("Down arrow", "Šipka dolů"),
    ("New character", "Nová postava"),
    ("Edit character", "Upravit postavu"),
    ("Name", "Jméno"),
    ("Who is speaking?", "Kdo mluví?"),
    ("Color {}", "Barva {}"),
    ("Delete with lines", "Smazat i s replikami"),
    ("Character deleted. Undo brings it back with its lines.",
     "Postava je smazaná. Tlačítkem Zpět ji vrátíš i s replikami."),
    ("Character 1", "Postava 1"),
    ("Added: {}", "Přidáno: {}"),
    (". Left out because they start after the video ends: {}", ". Vynecháno, protože začínají až po konci videa: {}"),
    ("Could not play: {}", "Nepodařilo se přehrát: {}"),

    // Export
    ("Give the dub a title first.", "Nejdřív dabing pojmenuj."),
    ("Add at least one line first.", "Nejdřív přidej aspoň jednu repliku."),
    ("This line has no text yet. Every line needs some.", "Tahle replika ještě nemá text. Každá nějaký potřebuje."),
    ("The video is missing, so it cannot be exported.", "Video chybí, takže ho nejde exportovat."),
    ("The video could not be opened, so it cannot be exported.", "Video se nepodařilo otevřít, takže ho nejde exportovat."),
    ("The video is not ready, so it cannot be exported yet.", "Video ještě není připravené, takže ho zatím nejde exportovat."),
    ("Exporting “{}”…", "Exportuji „{}“…"),
    ("{} already exists. Choose another name.", "{} už existuje. Zvol jiný název."),
    ("Saved to {}", "Uloženo do {}"),
    ("Export dub pack", "Exportovat dabingový balíček"),
    ("Export for the studio", "Exportovat pro studio"),
    ("Trackcast pack (.tcast)", "Balíček Trackcast (.tcast)"),
    ("Choicer Voicer pack (.zip)", "Balíček Choicer Voicer (.zip)"),
    ("Recommended", "Doporučeno"),
    ("More optimized: one modern video instead of hundreds of separate sound and picture files. Does not work in Choicer Voicer.",
     "Optimalizovanější: jedno moderní video místo stovek samostatných zvuků a obrázků. V Choicer Voiceru nefunguje."),
    ("Less optimized: larger, and it may take longer to export. Works in Choicer Voicer as well as in Trackcast.",
     "Méně optimalizovaný: je větší a export může trvat déle. Funguje v Choicer Voiceru i v Trackcastu."),

    // Settings
    ("Profile", "Profil"),
    ("Your name", "Tvoje jméno"),
    ("People you dub with see it", "Uvidí ho ti, se kterými dabuješ"),
    ("Enter a name. Until then, your previous one is kept.", "Zadej jméno. Do té doby platí to předchozí."),
    ("Picture", "Obrázek"),
    ("Stored only on this computer", "Uložený jen v tomto počítači"),
    ("Change picture", "Změnit obrázek"),
    ("Remove", "Odebrat"),
    ("Choose picture", "Vybrat obrázek"),
    ("This picture could not be read. Use a JPEG, PNG or WebP file.",
     "Obrázek se nepodařilo načíst. Použij soubor JPEG, PNG nebo WebP."),
    ("Could not save your name: {}", "Jméno se nepodařilo uložit: {}"),
    ("Could not save the settings: {}", "Nastavení se nepodařilo uložit: {}"),
    ("General", "Obecné"),
    ("Language", "Jazyk"),
    ("Language of the app", "Jazyk aplikace"),
    ("Same as the system", "Podle systému"),
    ("Page on start", "Stránka po spuštění"),
    ("What opens first when you start Trackcast", "Co se otevře jako první, když spustíš Trackcast"),
    ("Appearance", "Vzhled"),
    ("Theme", "Motiv"),
    ("Black, white or your own colors", "Černý, bílý, nebo z vlastních barev"),
    ("Own colors", "Vlastní barvy"),
    ("Background color", "Barva pozadí"),
    ("Pages and panels get shades of it", "Stránky a panely dostanou její odstíny"),
    ("Accent color", "Barva zvýraznění"),
    ("Main buttons and whatever is switched on", "Hlavní tlačítka a vše, co je zapnuté"),
    ("Text color", "Barva textu"),
    ("Black or white is used where this could not be read", "Kde by nebyla čitelná, použije se černá nebo bílá"),
    ("Black", "Černý"),
    ("White", "Bílý"),
    ("Animations", "Animace"),
    ("Smooth transitions between pages and controls", "Plynulé přechody mezi stránkami a ovládacími prvky"),
    ("Colored characters", "Barevné postavy"),
    ("Tell tracks apart by color instead of shades of gray", "Stopy se rozliší barvami místo odstínů šedi"),
    ("Audio", "Zvuk"),
    ("Output device", "Výstupní zařízení"),
    ("Where the editor plays sound", "Kde editor přehrává zvuk"),
    ("System default", "Výchozí v systému"),
    ("Volume", "Hlasitost"),
    ("Volume of the video in the editor", "Hlasitost videa v editoru"),
    ("Preview quality", "Kvalita náhledu"),
    ("Lower it if the video stutters. Exports are not affected.", "Sniž ji, pokud se video seká. Na export nemá vliv."),
    ("Subtitles on the video", "Titulky ve videu"),
    ("Show who is speaking and what they say", "Ve videu se ukáže, kdo mluví a co říká"),
    ("Follow playback", "Sledovat přehrávání"),
    ("Keep the playhead in view on the timeline", "Časová osa se posouvá tak, aby bylo přehrávané místo pořád vidět"),
    ("Play lines when selected", "Přehrát repliku při výběru"),
    ("Hear a line as soon as you click it or move to it", "Uslyšíš repliku, hned jak na ni klikneš nebo přejdeš"),
    ("Length of new lines", "Délka nových replik"),
    ("Used by “Add line here”", "Použije se u „Přidat repliku“"),
    ("Keyboard shortcuts", "Klávesové zkratky"),
    ("They work in the editor. Click the keys to change them, or press Escape to leave them as they are.",
     "Fungují v editoru. Kliknutím na klávesy je změníš, klávesou Escape je necháš tak, jak jsou."),
    ("Press the new keys…", "Stiskni nové klávesy…"),
    ("Not set", "Nenastaveno"),
    ("Back to the original keys", "Vrátit původní klávesy"),
    ("These keys no longer do this: {}", "Tyto klávesy už nedělají toto: {}"),
    ("Exports", "Export"),
    ("Format", "Formát"),
    ("Selected first when you export", "Bude předvybraný při exportu"),
    ("Video quality", "Kvalita videa"),
    ("For .tcast packs. Most H.264 videos are copied without losing picture quality.",
     "Pro balíčky .tcast. Většina videí v H.264 se jen zkopíruje, bez ztráty kvality obrazu."),
    ("Smaller file", "Menší soubor"),
    ("Balanced", "Vyvážená"),
    ("Best quality", "Nejlepší kvalita"),
    ("Export folder", "Složka pro export"),
    ("Choose folder", "Vybrat složku"),
    ("Data and app", "Data a aplikace"),
    ("Your data", "Tvoje data"),
    ("Projects and settings, {} MB", "Projekty a nastavení, {} MB"),
    ("Open folder", "Otevřít složku"),
    ("Tutorial", "Průvodce"),
    ("See the introduction again", "Projdi si úvod ještě jednou"),
    ("Show", "Ukázat"),
    ("Checking…", "Zjišťuji…"),
    ("Version {}, ready for both pack formats", "Verze {}, zvládne oba formáty balíčků"),
    ("Version {}, without Theora: it cannot make Choicer Voicer packs",
     "Verze {}, bez kodeku Theora: neumí vytvořit balíčky pro Choicer Voicer"),
    ("Not found. Videos will not work.", "Nenalezen. Videa nebudou fungovat."),
    ("Reset settings", "Obnovit výchozí nastavení"),
    ("Back to how they were at first. Your name, picture and projects are kept.",
     "Vrátí je do původního stavu. Jméno, obrázek i projekty zůstanou."),
    ("Reset", "Obnovit"),
    ("Version {}", "Verze {}"),
    ("Source code", "Zdrojový kód"),

    // Tutorial
    ("Welcome to Trackcast", "Vítej v Trackcastu"),
    ("Make dubs, alone or with friends. First, choose a name and a picture. They stay on this computer.",
     "Tvoř dabingy na vlastní pěst i s kamarády. Nejdřív si vyber jméno a obrázek. Zůstanou v tomto počítači."),
    ("What should people call you?", "Jak ti mají ostatní říkat?"),
    ("Continue", "Pokračovat"),
    ("Your projects and your dubbings wait here, so you can pick up where you left off.",
     "Tady čekají tvoje projekty a dabování. Kdykoli na ně můžeš navázat."),
    ("Turn a video into a dub pack. Drag on the timeline to mark a line, choose who says it and type what they say.",
     "Udělej z videa dabingový balíček. Tažením po časové ose označ repliku, vyber, kdo ji říká, a napiš její text."),
    ("Bring a pack to dub it. Soon friends with the same file will be able to join you, with one of you as the server.",
     "Otevři balíček, který chceš dabovat. Brzy se k tobě budou moct připojit kamarádi se stejným souborem a server poběží na jednom z vašich počítačů."),
    ("Your name, language, theme, sound and more. There are no accounts.",
     "Jméno, jazyk, motiv, zvuk a další. Žádné účty tu nejsou."),
    ("{} of {}", "{} ze {}"), // There are always 4: "ze čtyř".
    ("Skip", "Přeskočit"),
    ("Next", "Další"),
    ("Get started", "Začít"),
    ("Quit Trackcast", "Ukončit Trackcast"),
    ("Could not save your profile: {}", "Profil se nepodařilo uložit: {}"),

    // Errors
    ("FFmpeg was not found. Install it and restart Trackcast to work with videos.",
     "FFmpeg nebyl nalezen. Pro práci s videem ho nainstaluj a restartuj Trackcast."),
    ("FFmpeg was not found. Install it and restart Trackcast.", "FFmpeg nebyl nalezen. Nainstaluj ho a restartuj Trackcast."),
    ("FFmpeg failed: {}", "FFmpeg selhal: {}"),
    ("This FFmpeg cannot make Choicer Voicer packs. Install one with Theora and Vorbis.",
     "Tento FFmpeg neumí vytvořit balíčky pro Choicer Voicer. Nainstaluj verzi s kodeky Theora a Vorbis."),
    ("Track {}", "Stopa {}"),
    ("This file has no video that can be used", "Tento soubor neobsahuje použitelné video"),
    ("There is no frame at this position", "Na tomto místě není žádný snímek"),
    ("No frame could be read for the thumbnail", "Pro náhled se nepodařilo načíst žádný snímek"),
    ("Permission denied", "Přístup odepřen"),
    ("The disk is full", "Disk je plný"),
    ("The disk is read-only", "Na disk nejde zapisovat"),
    ("The file or folder does not exist", "Soubor nebo složka neexistuje"),
    ("Could not write to {}", "Nepodařilo se zapsat do složky {}"),
    ("Could not read {}", "Nepodařilo se načíst {}"),
    ("Could not open {}", "Nepodařilo se otevřít {}"),
    ("Cancelled", "Zrušeno"),
    ("This file is not a dub pack or a ZIP archive", "Tento soubor není dabingový balíček ani archiv ZIP"),
    ("No dub was found in this archive", "V tomto archivu není žádný dabing"),
    ("{} is too large", "{} je příliš velký soubor"),
    ("Unsafe file name in the pack: {}", "Nebezpečný název souboru v balíčku: {}"),
    ("{} is missing from the pack", "V balíčku chybí {}"),
    ("The pack's manifest could not be read", "Popis balíčku se nepodařilo načíst"),
    ("This is not a Trackcast pack", "Tohle není balíček Trackcast"),
    ("This pack was made with a newer version of Trackcast", "Tento balíček vznikl v novější verzi Trackcastu"),
    ("The pack's video name is not valid", "Název videa v balíčku není platný"),
    ("Unknown", "Neznámá postava"),
    ("The pack lists a character twice", "Balíček obsahuje jednu postavu dvakrát"),
    ("Line {} in the pack is not valid", "Replika {} v balíčku není platná"),
    ("Choose a folder to export to", "Vyber složku pro export"),
    ("This pack has no dub video, so there is nothing to dub against",
     "Balíček neobsahuje video, takže není co dabovat"),
    ("This pack has no lines with dub timestamps", "Balíček neobsahuje žádné načasované repliky"),
    ("No subtitles were found in this file", "V tomto souboru nejsou žádné titulky"),
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn table_has_no_duplicates_and_keeps_placeholders() {
        let mut seen = HashSet::new();
        for (english, czech) in CS {
            assert!(seen.insert(english), "twice: {english}");
            let holes = |text: &str| text.matches("{}").count();
            assert_eq!(holes(english), holes(czech), "{english}");
        }
    }

    #[test]
    fn one_letter_words_stay_with_the_next_one() {
        assert_eq!(glue("v a (s „k"), "v\u{a0}a\u{a0}(s\u{a0}„k");
        assert_eq!(glue("{} z balíčku a"), "{} z\u{a0}balíčku a");
    }

    #[test]
    fn system_errors_are_named_in_simple_words() {
        use anyhow::Context;
        let missing = std::fs::read("/no/such/file").map_err(zip::result::ZipError::from);
        let error = missing.context("Could not open it").unwrap_err();
        let text = describe(&error);
        assert!(text.starts_with("Could not open it: "), "{text}");
        assert!(
            text.ends_with(": The file or folder does not exist"),
            "{text}"
        );
    }

    #[test]
    fn czech_and_slovak_systems_get_czech() {
        assert_eq!(from_locale("cs-CZ"), Language::Czech);
        assert_eq!(from_locale("sk_SK.UTF-8"), Language::Czech);
        assert_eq!(from_locale("en-US"), Language::English);
        assert_eq!(from_locale(""), Language::English);
    }
}
