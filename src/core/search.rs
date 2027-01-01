//! The one text match of the app: every word typed starts a word of the label, accents and case ignored, and a French
//! word also finds the English names ("batterie" finds "Drum kit"). Used by the panel's search; the sound list can use it too.

/// French word (no accents) and what it stands for in the app's English names.
const FRENCH: &[(&str, &str)] = &[
    ("accordeon", "accordion"), ("aide", "about"), ("aigu", "eq"), ("annuler", "undo"), ("basse", "bass"), ("batterie", "drum"), ("boucle", "loop"), ("bruit", "noise"),
    ("chanson", "song"), ("choeur", "choir"), ("clarinette", "clarinet"), ("clavier", "keys"), ("clavecin", "harpsichord"), ("clic", "click"), ("cloche", "bell"), ("coller", "paste"),
    ("compresseur", "compressor"), ("copier", "copy"), ("cordes", "string"), ("couper", "split"), ("couper", "cut"), ("couper", "trim"), ("cuivres", "brass"), ("decouper", "split"),
    ("distorsion", "drive"), ("dossier", "folder"), ("dupliquer", "duplicate"), ("echantillon", "sample"), ("echo", "echo"), ("effacer", "delete"), ("egaliseur", "eq"), ("enregistrer", "record"), ("enregistrer", "save"),
    ("envers", "reverse"), ("exporter", "export"), ("flute", "flute"), ("guitare", "guitar"), ("harpe", "harp"), ("hauteur", "pitch"), ("inverser", "reverse"), ("jouer", "play"),
    ("lire", "play"), ("morceau", "song"), ("nappe", "pad"), ("nettoyer", "clean"), ("normaliser", "normalize"), ("nouveau", "new"), ("nouvelle", "new"), ("orgue", "organ"),
    ("ouvrir", "open"), ("parametres", "settings"), ("piste", "track"), ("pompe", "pump"), ("refaire", "redo"), ("reglages", "settings"), ("renommer", "rename"), ("reverberation", "reverb"),
    ("rogner", "trim"), ("saturation", "drive"), ("sauvegarder", "save"), ("selectionner", "select"), ("sifflet", "whistle"), ("son", "sound"), ("supprimer", "delete"), ("supprimer", "remove"),
    ("tonalite", "pitch"), ("tout", "all"), ("trompette", "trumpet"), ("violon", "violin"), ("violoncelle", "cello"), ("vitesse", "speed"), ("voix", "voice"), ("voix", "choir"), ("volume", "amplify"),
];

/// Lower case, no accents, anything that is not a letter or a digit a space.
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        match c {
            'à' | 'â' | 'ä' => out.push('a'),
            'é' | 'è' | 'ê' | 'ë' => out.push('e'),
            'î' | 'ï' => out.push('i'),
            'ô' | 'ö' => out.push('o'),
            'ù' | 'û' | 'ü' => out.push('u'),
            'ç' => out.push('c'),
            'œ' => out.push_str("oe"),
            c if c.is_alphanumeric() => out.push(c),
            _ => out.push(' '),
        }
    }
    out
}

/// A query ready to be matched against many names: each word typed, with the English it may stand for.
pub struct Query(Vec<Vec<String>>);

impl Query {
    pub fn new(text: &str) -> Query {
        Query(fold(text).split_whitespace().map(|w| {
            let mut alts = vec![w.to_string()];
            // From three letters a French word being typed already finds its English.
            alts.extend(FRENCH.iter().filter(|(fr, _)| w.len() >= 3 && fr.starts_with(w) || *fr == w).map(|(_, en)| en.to_string()));
            alts
        }).collect())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn matches(&self, name: &str) -> bool {
        let name = fold(name);
        !self.0.is_empty() && self.0.iter().all(|alts| alts.iter().any(|a| name.split_whitespace().any(|w| w.starts_with(a.as_str())) || name.contains(a.as_str()) && a.len() >= 3))
    }
}

#[cfg(test)]
mod tests {
    use super::Query;

    #[test]
    fn french_words_accents_and_case_find_the_english_names() {
        let hit = |q: &str, name: &str| Query::new(q).matches(name);
        for (q, name) in [("batterie", "Drum kit"), ("BASSE", "Sub bass"), ("écho", "Echo"), ("couper", "Split"), ("couper", "Cut"), ("batt", "Big drums"), ("Réverb", "Reverb"), ("piano doux", "Soft piano doux"), ("guitare", "Steel guitar"), ("rev", "Reverse cymbal"), ("ete", "Été")] {
            assert!(hit(q, name), "{q} -> {name}");
        }
        assert!(!hit("batterie", "Soft piano") && !hit("", "Echo") && !hit("drum piano", "Drum kit"));
    }
}
