//! The generated Rows' hints: the line More Controls shows under the
//! selected Row, each Row's own. A Row's hint is a message label in its
//! menu's `helpMes_`; the messages are each language's `0.arc`
//! (`resident/03.bin`), which gets the Rows' messages at launch, below any
//! Mod, as the menu gets its Rows (`MORE_CONTROLS_EDIT`). Where it can't
//! (a Mod's own `0.arc`, a language not here), a Row keeps its source
//! Row's hint, as before.
//!
//! Darkshade's six Rows keep his descriptions, in each of his languages,
//! from his KIU v355 handoff (used with his permission): Motion Control's
//! from his final wording (`build_motion_wording_update.py`, and
//! `finalized_localizations.json`), Autosave's from v271
//! (`build_eighteen_resources_v271.py`), and Health, Score, Battery and
//! View's from v252 (`visibility_descriptions_v252.json`), with his
//! furigana on the one Japanese line he gives it to (Battery).
//!
//! The rest, and the HUD and System buttons', are the port's own, in the game's wording for its terms in each language.
use zakuro_fs::{menu, msbt, FsError};

/// the archive member holding the Options messages
const MESSAGES: &str = "resident/03.bin";

/// the languages, in the order of `HINTS`' texts
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Language {
    English,
    French,
    German,
    Italian,
    Spanish,
    Japanese,
}

/// a locale folder's language, as Darkshade's package maps them
fn language(locale: &str) -> Option<Language> {
    Some(match locale {
        "us" | "eu" => Language::English,
        "us_fr" | "eu_fr" => Language::French,
        "eu_de" => Language::German,
        "eu_it" => Language::Italian,
        "us_es" | "eu_es" => Language::Spanish,
        "jp" => Language::Japanese,
        _ => return None,
    })
}

/// each setting's and button's name and its hint: English, French, German,
/// Italian, Spanish and Japanese. `{漢字|かんじ}` is furigana (`msbt::encode`).
const HINTS: [(&str, [&str; 6]); 24] = [
    // the port's: English, then the port's own translations
    ("pcrow", [
        "Display the frame rate in a corner of the screen.",
        "Affichez la fréquence d'images\ndans un coin de l'écran.",
        "Blende die Bildrate in einer Ecke\ndes Bildschirms ein.",
        "Mostra la frequenza dei fotogrammi\nin un angolo dello schermo.",
        "Muestra la tasa de fotogramas\nen una esquina de la pantalla.",
        "{画面|がめん}のすみにフレームレートを{表示|ひょうじ}します。",
    ]),
    // Darkshade's
    ("motion", [
        "Toggle the motion control on or off.\nWhen enabled, move the system to aim the reticle.",
        "Activez ou désactivez les capteurs.\nUne fois activés, déplacez la console pour viser.",
        "Schalte Motion Control ein oder aus.\nWenn aktiv, bewege die Konsole zum Zielen.",
        "Attiva o disattiva i sensori.\nQuando sono attivi, muovi la console per mirare.",
        "Activa o desactiva el control de movimiento.\nCuando está activado, mueve la consola para apuntar.",
        "モーション操作のオン・オフを切り替えます。\nオンのときは本体を動かして照準を合わせます。",
    ]),
    ("autosave", [
        "Display the autosave indicator\nwhile the game is saving.",
        "Affiche l'icône de sauvegarde automatique\npendant la sauvegarde.",
        "Zeige das Symbol beim automatischen\nSpeichern an.",
        "Mostra l'icona del salvataggio automatico\nmentre il gioco salva.",
        "Muestra el indicador de guardado automático\nmientras se guarda la partida.",
        "ゲームを保存している間、\nオートセーブのマークを表示します。",
    ]),
    ("health", [
        "Display Pit's health on the top screen\nwhen in battle. (For experts only.)",
        "Affichez la vie de Pit sur l'écran supérieur\nen combat (à tenter si vous êtes habile).",
        "Blende Pits Lebensenergie im Kampf auf dem\noberen Bildschirm ein. (Nur für Experten.)",
        "Mostra la salute di Pit sullo schermo superiore\nin battaglia (solo per esperti).",
        "Muestra la salud de Pit en la pantalla superior\nen combate. (Solo para jugadores expertos.)",
        "戦闘中、上画面にピットの体力を表示します。\n（上級者用）",
    ]),
    ("score", [
        "Display the current score on the top screen\nwhen in battle. (For experts only.)",
        "Affichez le score actuel sur l'écran supérieur\nen combat (à tenter si vous êtes habile).",
        "Blende den aktuellen Punktestand im Kampf auf\ndem oberen Bildschirm ein. (Nur für Experten.)",
        "Mostra il punteggio attuale sullo schermo superiore\nin battaglia (solo per esperti).",
        "Muestra la puntuación actual en la pantalla superior\nen combate. (Solo para jugadores expertos.)",
        "戦闘中、上画面に現在のスコアを表示します。\n（上級者用）",
    ]),
    ("battery", [
        "Display the battery indicator on the top screen.",
        "Affichez l'indicateur de batterie sur l'écran supérieur.",
        "Blende die Batterieanzeige auf dem oberen Bildschirm ein.",
        "Mostra l'indicatore di batteria sullo schermo superiore.",
        "Muestra el indicador de batería en la pantalla superior.",
        "{上画面|うえがめん}にバッテリー{残量|ざんりょう}を{表示|ひょうじ}します。",
    ]),
    ("view", [
        "Display the change view prompt on the top screen\nwhen in battle. (For experts only.)",
        "Affichez « Changer la vue » sur l'écran supérieur\nen combat (à tenter si vous êtes habile).",
        "Blende „Perspektive ändern“ auf dem oberen\nBildschirm im Kampf ein. (Nur für Experten.)",
        "Mostra «Cambia visuale» sullo schermo superiore\nin battaglia (solo per esperti).",
        "Muestra «Cambiar cámara» en la pantalla superior\nen combate. (Solo para jugadores expertos.)",
        "戦闘中、上画面に「視点きりかえ」を表示します。\n（上級者用）",
    ]),
    // the port's: English, then the port's own translations
    ("portraits", [
        "Display the portraits of the characters\nwho speak during battles.",
        "Affichez les portraits des personnages\nqui parlent pendant les combats.",
        "Blende im Kampf die Porträts der\nsprechenden Figuren ein.",
        "Mostra i ritratti dei personaggi\nche parlano in battaglia.",
        "Muestra los retratos de los personajes\nque hablan durante los combates.",
        "{戦闘中|せんとうちゅう}、{話|はな}している{人物|じんぶつ}の{絵|え}を{表示|ひょうじ}します。",
    ]),
    ("specialorb", [
        "Display the Special Attack orb\non the bottom screen in Air Battle.",
        "Affichez l'orbe d'attaque spéciale sur\nl'écran inférieur en combat aérien.",
        "Blende im Luftkampf die Spezialangriff-Kugel\nauf dem unteren Bildschirm ein.",
        "Mostra la sfera dell'attacco speciale sullo\nschermo inferiore nelle battaglie aeree.",
        "Muestra el orbe de ataque especial en la\npantalla inferior en combate aéreo.",
        "{空中戦|くうちゅうせん}で{下画面|したがめん}にスペシャルアタックの{玉|たま}を{表示|ひょうじ}します。",
    ]),
    ("powers", [
        "Display your set powers on the bottom screen\nin Land Battle.",
        "Affichez les dons sélectionnés sur l'écran\ninférieur en combat terrestre.",
        "Blende im Bodenkampf die ausgewählten Effekte\nauf dem unteren Bildschirm ein.",
        "Mostra i doni selezionati sullo schermo\ninferiore nelle battaglie terrestri.",
        "Muestra los dones seleccionados en la pantalla\ninferior en combate terrestre.",
        "{地上戦|ちじょうせん}で{下画面|したがめん}にセットした{奇跡|きせき}を{表示|ひょうじ}します。",
    ]),
    ("hearts", [
        "Display the intensity and the hearts you've\ncollected on the bottom screen in battle.",
        "Affichez l'intensité et les cœurs obtenus\nsur l'écran inférieur en combat.",
        "Blende im Kampf die Stufe und die gesammelten\nHerzen auf dem unteren Bildschirm ein.",
        "Mostra l'intensità e i cuori raccolti sullo\nschermo inferiore in battaglia.",
        "Muestra la intensidad y los corazones obtenidos\nen la pantalla inferior en combate.",
        "{下画面|したがめん}にホンキ{度|ど}と{集|あつ}めたハートを{表示|ひょうじ}します。",
    ]),
    // the submenus' other settings and their buttons, the port's too
    ("flick", [
        "Dash by flicking the movement stick\nor keys in a direction.",
        "Courez en donnant un coup sec au stick\nou aux touches de déplacement.",
        "Sprinte, indem du den Bewegungsstick oder\ndie Tasten kurz antippst.",
        "Scatta muovendo di colpo la leva\no i tasti di movimento.",
        "Esprinta moviendo de golpe la palanca\no las teclas de movimiento.",
        "スティックをはじくとダッシュします。",
    ]),
    ("walk", [
        "Walk unless you hold the walk button,\nwhich then makes Pit run.",
        "Marchez par défaut. Maintenez la touche\nde marche pour courir.",
        "Gehe standardmäßig. Halte die Gehen-Taste,\num zu laufen.",
        "Cammina normalmente. Tieni premuto il\npulsante di camminata per correre.",
        "Camina por defecto. Mantén pulsado el\nbotón de caminar para correr.",
        "いつも{歩|ある}きます。\n{歩|ある}くボタンをおしている{間|あいだ}は{走|はし}ります。",
    ]),
    ("mouseaccel", [
        "Turn farther when you move the mouse\nquickly.",
        "Tournez davantage en déplaçant\nrapidement la souris.",
        "Drehe dich bei schnellen Mausbewegungen\nweiter.",
        "Ruota di più se muovi il mouse\nvelocemente.",
        "Gira más al mover el ratón\nrápidamente.",
        "マウスをすばやく動かすと、\n大きく向きを変えます。",
    ]),
    ("mousex", [
        "Swap left and right when aiming\nwith the mouse.",
        "Inversez la gauche et la droite\nlorsque vous visez à la souris.",
        "Vertausche links und rechts beim\nZielen mit der Maus.",
        "Inverti destra e sinistra quando\nmiri con il mouse.",
        "Invierte izquierda y derecha al\napuntar con el ratón.",
        "マウスの{左右|さゆう}を{逆|ぎゃく}にします。",
    ]),
    ("mousey", [
        "Swap up and down when aiming\nwith the mouse.",
        "Inversez le haut et le bas\nlorsque vous visez à la souris.",
        "Vertausche oben und unten beim\nZielen mit der Maus.",
        "Inverti su e giù quando\nmiri con il mouse.",
        "Invierte arriba y abajo al\napuntar con el ratón.",
        "マウスの{上下|じょうげ}を{逆|ぎゃく}にします。",
    ]),
    ("sticky", [
        "Swap up and down when aiming\nwith the stick.",
        "Inversez le haut et le bas\nlorsque vous visez au stick.",
        "Vertausche oben und unten beim\nZielen mit dem Stick.",
        "Inverti su e giù quando\nmiri con la leva.",
        "Invierte arriba y abajo al\napuntar con la palanca.",
        "スティックの{上下|じょうげ}を{逆|ぎゃく}にします。",
    ]),
    ("gyroy", [
        "Swap up and down when aiming\nwith the motion control.",
        "Inversez le haut et le bas\nlorsque vous visez avec les capteurs.",
        "Vertausche oben und unten beim\nZielen mit Motion Control.",
        "Inverti su e giù quando\nmiri con i sensori.",
        "Invierte arriba y abajo al apuntar\ncon el control de movimiento.",
        "モーション{操作|そうさ}の{上下|じょうげ}を{逆|ぎゃく}にします。",
    ]),
    ("wifi", [
        "Display the wireless indicator\non the top screen.",
        "Affichez l'indicateur de connexion sans fil\nsur l'écran supérieur.",
        "Blende die Anzeige der drahtlosen Verbindung\nauf dem oberen Bildschirm ein.",
        "Mostra l'indicatore della connessione wireless\nsullo schermo superiore.",
        "Muestra el indicador de conexión inalámbrica\nen la pantalla superior.",
        "{上画面|うえがめん}に{無線|むせん}のマークを{表示|ひょうじ}します。",
    ]),
    ("dualscreen", [
        "Show both of the system's screens\nin the window.",
        "Affichez les deux écrans de la console\ndans la fenêtre.",
        "Zeige beide Bildschirme der Konsole\nim Fenster.",
        "Mostra entrambi gli schermi della console\nnella finestra.",
        "Muestra las dos pantallas de la consola\nen la ventana.",
        "{上画面|うえがめん}と{下画面|したがめん}の{両方|りょうほう}を{表示|ひょうじ}します。",
    ]),
    ("integer", [
        "Enlarge the picture by whole steps only,\nfor even pixels.",
        "N'agrandissez l'image que par multiples entiers,\npour des pixels réguliers.",
        "Vergrößere das Bild nur in ganzen Stufen,\nfür gleichmäßige Pixel.",
        "Ingrandisci l'immagine solo per multipli interi,\nper pixel uniformi.",
        "Amplía la imagen solo en múltiplos enteros\npara tener píxeles uniformes.",
        "{画面|がめん}を{整数倍|せいすうばい}だけで{大|おお}きくします。",
    ]),
    ("mute", [
        "Turn all of the game's sound off.",
        "Coupez tous les sons du jeu.",
        "Schalte den gesamten Ton des Spiels aus.",
        "Disattiva tutti i suoni del gioco.",
        "Silencia todos los sonidos del juego.",
        "{音|おと}をすべて{消|け}します。",
    ]),
    ("hud", [
        "Choose what is displayed during battles.",
        "Choisissez ce qui s'affiche\npendant les combats.",
        "Wähle, was im Kampf eingeblendet wird.",
        "Scegli cosa mostrare durante le battaglie.",
        "Elige qué se muestra durante los combates.",
        "{戦闘中|せんとうちゅう}に{表示|ひょうじ}するものを{選|えら}びます。",
    ]),
    ("system", [
        "Change the window and the sound.",
        "Modifiez la fenêtre et le son.",
        "Ändere das Fenster und den Ton.",
        "Modifica la finestra e l'audio.",
        "Cambia la ventana y el sonido.",
        "{画面|がめん}と{音|おと}の{設定|せってい}をします。",
    ]),
];

/// the message label of a generated Row's hint
pub(super) fn label(body: &str) -> String {
    format!("KiuRowHelp_{body}")
}

/// the locale folder's `0.arc` with the generated Rows' hints added, for
/// `path` (`<locale>/0.arc`)
pub(super) fn add(path: &str, arc: &[u8]) -> Result<Vec<u8>, FsError> {
    let invalid = || FsError::BadMessages("no hints for this language");
    let language = path.split('/').next().and_then(language).ok_or_else(invalid)?;
    let files = menu::darc_read(arc)?;
    let messages = &files.iter().find(|(name, _)| name == MESSAGES).ok_or(FsError::BadMessages("no Options messages"))?.1;
    let labels: Vec<String> = HINTS.iter().map(|(body, _)| label(body)).collect();
    let added: Vec<(&str, Vec<u16>)> = HINTS.iter().zip(&labels)
        .map(|((_, texts), label)| (label.as_str(), msbt::encode(texts[language as usize])))
        .collect();
    menu::darc_replace(arc, MESSAGES, &msbt::add(messages, &added)?)
}

/// the `0.arc` of the More Controls archive at `path`
/// (`<locale>/menu/190.zrc`)
pub(super) fn messages_path(path: &str) -> Option<String> {
    Some(format!("{}/0.arc", path.split('/').next()?))
}

/// whether the hints will be there for the More Controls archive at
/// `path`: its language's stock `0.arc` takes them (a Mod's leaves it out)
pub(super) fn ready(path: &str, stock: &dyn Fn(&str) -> Option<Vec<u8>>) -> bool {
    let Some(messages) = messages_path(path) else { return false };
    stock(&messages).is_some_and(|arc| add(&messages, &arc).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_setting_has_a_hint_of_at_most_two_lines() {
        let keys: Vec<&str> = super::super::submenus::SETTINGS.iter().map(|setting| setting.key).chain(["hud", "system"]).collect();
        for key in &keys {
            let (_, texts) = HINTS.iter().find(|(name, _)| name == key).expect(key);
            for text in texts {
                assert!(text.lines().count() <= 2 && !text.is_empty(), "{text}");
                // as long as Darkshade's longest, which he measured to fit
                assert!(text.lines().all(|line| line.chars().count() <= 57), "{text}");
            }
        }
        assert_eq!(HINTS.len(), keys.len());
        assert_eq!(language("eu_de"), Some(Language::German));
        assert_eq!(language("kr"), None);
        assert_eq!(messages_path("us_fr/menu/190.zrc").as_deref(), Some("us_fr/0.arc"));
    }

    /// KIU_LABEL_SRC: a folder with `<locale>_0.arc` from dumps; each
    /// language's archive takes the hints, keeps its own messages, and the
    /// Japanese hints' kanji are ones the game's own messages use
    #[test]
    #[ignore]
    fn each_dumped_language_takes_the_hints() {
        let Ok(dir) = std::env::var("KIU_LABEL_SRC") else { return };
        for locale in ["us", "us_fr", "us_es", "eu", "eu_fr", "eu_de", "eu_it", "eu_es", "jp"] {
            let Ok(arc) = std::fs::read(format!("{dir}/{locale}_0.arc")) else { continue };
            let path = format!("{locale}/0.arc");
            let added = add(&path, &arc).unwrap();
            let before = menu::darc_read(&arc).unwrap();
            let after = menu::darc_read(&added).unwrap();
            let messages = |files: &[(String, Vec<u8>)]| files.iter().find(|(n, _)| n == MESSAGES).unwrap().1.clone();
            let (old, new) = (messages(&before), messages(&after));
            for (name, data) in &before {
                if name != MESSAGES { assert_eq!(after.iter().find(|(n, _)| n == name).unwrap().1, *data, "{name}"); }
            }
            let text = |m: &[u8], label: &str| msbt::message(m, label).unwrap().map(|u| String::from_utf16_lossy(&u));
            assert_eq!(text(&new, "Opt_ctl__015"), text(&old, "Opt_ctl__015"));
            let language = language(locale).unwrap();
            for (body, texts) in HINTS {
                assert_eq!(msbt::message(&new, &label(body)).unwrap(), Some(msbt::encode(texts[language as usize])), "{locale} {body}");
            }
            println!("{locale}: {} -> {} bytes, {}", arc.len(), added.len(), text(&new, &label("specialorb")).unwrap());
            if language == Language::Japanese {
                // every kanji of the hints, somewhere in the game's own messages
                let all: String = String::from_utf16_lossy(&old.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect::<Vec<_>>());
                for (body, texts) in HINTS {
                    for c in texts[5].chars().filter(|c| ('\u{4E00}'..='\u{9FFF}').contains(c)) {
                        assert!(all.contains(c), "{body}: {c} is not in the game's messages");
                    }
                }
            }
        }
    }
}
