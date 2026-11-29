(function (root, factory) {
    var api = factory();
    if (typeof module === 'object' && module.exports) module.exports = api;
    if (root) root.SSNProfanityLists = api;
})(typeof window !== 'undefined' ? window : this, function () {
    'use strict';

    // Built-in profanity lists for chat moderation, one per language. The streamer picks the
    // languages in Chat filters; the hub hides matching messages before delivery.
    //   words:    a chat word must equal the entry.
    //   stems:    a chat word must start with the entry, directly or after one of the prefixes.
    // Words are compared in lower case; Russian "ё" is compared as "е".
    var LISTS = {
        en: {
            words: ['cock', 'cocks', 'dick', 'dicks', 'fag', 'fags', 'prick', 'pricks', 'pussy', 'pussies', 'retard', 'retards', 'retarded'],
            stems: ['asshole', 'bastard', 'bitch', 'cocksuck', 'cunt', 'dickhead', 'faggot', 'fuck', 'nigga', 'nigger', 'shit', 'slut', 'twat', 'wanker', 'whore'],
            prefixes: ['mother', 'bull', 'dip', 'horse', 'dog', 'chicken', 'holy']
        },
        ru: {
            words: ['бля', 'сука', 'суки', 'суке', 'суку', 'сукой', 'сучий', 'сучье'],
            stems: ['хуй', 'хуе', 'хуя', 'хую', 'хуи', 'пизд', 'бляд', 'блят', 'еба', 'ебу', 'ебл', 'ебн', 'еби', 'ебет', 'ебуч', 'муда', 'мудил', 'пидор', 'пидар', 'пидр', 'залуп', 'гандон', 'шлюх', 'сучк', 'сучар'],
            prefixes: ['за', 'на', 'по', 'от', 'ото', 'вы', 'до', 'об', 'объ', 'под', 'подъ', 'раз', 'разъ', 'рас', 'съ', 'у', 'при', 'пере', 'недо', 'о', 'въ', 'из', 'изъ', 'не', 'про']
        }
    };

    function languages() {
        return Object.keys(LISTS);
    }

    function codes(value) {
        var list = Array.isArray(value) ? value : String(value === undefined || value === null ? '' : value).split(',');
        return list.map(function (entry) {
            return String(entry).trim().toLowerCase();
        }).filter(function (code) {
            return Object.prototype.hasOwnProperty.call(LISTS, code);
        });
    }

    function wordHits(word, list) {
        if (list.words.indexOf(word) !== -1) return true;
        var starts = [''].concat(list.prefixes);
        for (var p = 0; p < starts.length; p++) {
            if (word.indexOf(starts[p]) !== 0) continue;
            var rest = word.slice(starts[p].length);
            for (var s = 0; s < list.stems.length; s++) {
                if (rest.indexOf(list.stems[s]) === 0) return true;
            }
        }
        return false;
    }

    // True when the text has a word from one of the chosen languages.
    function matches(text, languageCodes) {
        var chosen = codes(languageCodes);
        if (!chosen.length || !text) return false;
        var words = String(text).toLowerCase().replace(/ё/g, 'е').split(/[^a-z0-9а-я]+/);
        for (var w = 0; w < words.length; w++) {
            if (!words[w]) continue;
            for (var c = 0; c < chosen.length; c++) {
                if (wordHits(words[w], LISTS[chosen[c]])) return true;
            }
        }
        return false;
    }

    // Same exemptions as the other chat filters: donations and the host's own messages stay.
    function hides(message, languageCodes) {
        if (!message || message.hasDonation || message.host) return false;
        return matches(message.chatmessage, languageCodes);
    }

    return { languages: languages, matches: matches, hides: hides };
});
