//! The stream fields of the channel details: one row per field the source
//! reads or can edit, built from its core snapshot entry. A draft is a row
//! whose value the user changed; `edit` turns the drafts into one core edit.
//! Only the declared capabilities pick the rows; no platform is named here.

use crate::locale::Locale;
use crate::{FieldKind, IconName, StreamFieldView};
use gdv_core::{StreamEdit, StreamEditField, StreamSource, StreamVisibility};
use slint::{Model, ModelRc, SharedString, VecModel};
use std::rc::Rc;

/// Where a row sits: beside the thumbnail, in the column grid, or across
/// the full width.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Slot {
    Top,
    Short,
    Long,
}

const VISIBILITY: [(StreamVisibility, &str, IconName); 3] = [
    (
        StreamVisibility::Public,
        "stream.visibility.public",
        IconName::Globe,
    ),
    (
        StreamVisibility::Unlisted,
        "stream.visibility.unlisted",
        IconName::Link,
    ),
    (
        StreamVisibility::Private,
        "stream.visibility.private",
        IconName::Lock,
    ),
];

/// Languages offered for a stream, by ISO 639-1 code, each named in itself.
const LANGUAGES: [(&str, &str); 32] = [
    ("ar", "العربية"),
    ("bg", "Български"),
    ("ca", "Català"),
    ("cs", "Čeština"),
    ("da", "Dansk"),
    ("de", "Deutsch"),
    ("el", "Ελληνικά"),
    ("en", "English"),
    ("es", "Español"),
    ("fi", "Suomi"),
    ("fr", "Français"),
    ("hi", "हिन्दी"),
    ("hu", "Magyar"),
    ("id", "Bahasa Indonesia"),
    ("it", "Italiano"),
    ("ja", "日本語"),
    ("ko", "한국어"),
    ("ms", "Bahasa Melayu"),
    ("nl", "Nederlands"),
    ("no", "Norsk"),
    ("pl", "Polski"),
    ("pt", "Português"),
    ("ro", "Română"),
    ("ru", "Русский"),
    ("sk", "Slovenčina"),
    ("sv", "Svenska"),
    ("th", "ไทย"),
    ("tl", "Tagalog"),
    ("tr", "Türkçe"),
    ("uk", "Українська"),
    ("vi", "Tiếng Việt"),
    ("zh", "中文"),
];

fn list<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(items)))
}

fn texts<S: AsRef<str>>(items: &[S]) -> ModelRc<SharedString> {
    list(items.iter().map(|item| item.as_ref().into()).collect())
}

/// The rows of one source. A field shows when the source reports a value
/// or the connected source can edit it.
pub fn rows(
    source: &StreamSource,
    connected: bool,
    locale: &Locale,
) -> Vec<(Slot, StreamFieldView)> {
    let caps = &source.stream;
    let fields = &source.fields;
    let can = |field| connected && caps.edit.contains(&field);
    let row = |key: &str, kind, icon, label: &str, editable| StreamFieldView {
        key: key.into(),
        kind,
        icon,
        label: locale.t(label).into(),
        editable,
        ..Default::default()
    };
    let mut out = Vec::new();
    let mut text = |slot, key, kind, icon, label, value: Option<&String>, edit| {
        if can(edit) || value.is_some_and(|value| !value.is_empty()) {
            let mut view = row(key, kind, icon, label, can(edit));
            view.value = value.map_or_else(SharedString::new, |value| value.as_str().into());
            out.push((slot, view));
        }
    };
    let line = FieldKind::Line;
    text(
        Slot::Top,
        "title",
        line,
        IconName::Type,
        "stream.title",
        fields.title.as_ref(),
        StreamEditField::Title,
    );
    text(
        Slot::Top,
        "category",
        line,
        IconName::LayoutGrid,
        "sources.category",
        fields.category.as_ref(),
        StreamEditField::Category,
    );
    text(
        Slot::Long,
        "description",
        FieldKind::Block,
        IconName::AlignLeft,
        "stream.description",
        fields.description.as_ref(),
        StreamEditField::Description,
    );

    let editable = can(StreamEditField::Language);
    let language = fields.language.as_deref().unwrap_or_default();
    if editable || !language.is_empty() {
        let mut codes: Vec<&str> = if editable {
            LANGUAGES.iter().map(|(code, _)| *code).collect()
        } else {
            vec![]
        };
        if !language.is_empty() && !codes.iter().any(|code| code.eq_ignore_ascii_case(language)) {
            codes.push(language);
        }
        let name = |code: &str| -> SharedString {
            LANGUAGES
                .iter()
                .find(|(known, _)| *known == code)
                .map_or(code, |(_, name)| *name)
                .into()
        };
        let at = codes
            .iter()
            .position(|code| code.eq_ignore_ascii_case(language));
        let mut view = row(
            "language",
            FieldKind::Select,
            IconName::Languages,
            "stream.language",
            editable,
        );
        view.items = texts(&codes);
        view.choices = list(codes.iter().map(|code| name(code)).collect());
        view.selected = list(
            codes
                .iter()
                .map(|code| code.eq_ignore_ascii_case(language))
                .collect(),
        );
        view.current = at.map_or(-1, |at| at as i32);
        view.value = at.map_or_else(SharedString::new, |at| name(codes[at]));
        out.push((Slot::Short, view));
    }
    let editable = can(StreamEditField::Visibility);
    if editable || fields.visibility.is_some() {
        let mut view = row(
            "visibility",
            FieldKind::Choice,
            IconName::Globe,
            "stream.visibility",
            editable,
        );
        let shown: Vec<_> = VISIBILITY
            .iter()
            .filter(|(value, ..)| editable || fields.visibility == Some(*value))
            .collect();
        view.choices = list(
            shown
                .iter()
                .map(|(_, key, _)| locale.t(key).into())
                .collect(),
        );
        view.choice_icons = list(shown.iter().map(|(.., icon)| *icon).collect());
        view.selected = list(
            shown
                .iter()
                .map(|(value, ..)| fields.visibility == Some(*value))
                .collect(),
        );
        out.push((Slot::Short, view));
    }
    let editable = can(StreamEditField::Branded);
    if editable || fields.branded.is_some() {
        let mut view = row(
            "branded",
            FieldKind::Toggle,
            IconName::BadgeDollarSign,
            "stream.branded",
            editable,
        );
        view.on = fields.branded == Some(true);
        out.push((Slot::Short, view));
    }
    let editable = can(StreamEditField::Tags);
    let tags = fields.tags.as_deref().unwrap_or_default();
    if editable || !tags.is_empty() {
        let mut view = row(
            "tags",
            FieldKind::List,
            IconName::Tags,
            "stream.tags",
            editable,
        );
        view.items = texts(tags);
        out.push((Slot::Long, view));
    }
    let editable = can(StreamEditField::Labels);
    let on = fields.labels.as_deref().unwrap_or_default();
    if editable || !on.is_empty() {
        let ids = if editable { caps.labels.as_slice() } else { on };
        let mut view = row(
            "labels",
            FieldKind::Multi,
            IconName::ShieldAlert,
            "stream.labels",
            editable,
        );
        view.items = texts(ids);
        view.choices = list(ids.iter().map(|id| label_name(locale, id)).collect());
        view.selected = list(ids.iter().map(|id| on.contains(id)).collect());
        out.push((Slot::Long, view));
    }
    out
}

/// The localized name of a content label id; an unknown id shows as it is.
fn label_name(locale: &Locale, id: &str) -> SharedString {
    locale
        .lookup(&format!("stream.label.{id}"))
        .map_or_else(|| id.into(), Into::into)
}

/// The draft holds the same value as the row.
pub fn same(a: &StreamFieldView, b: &StreamFieldView) -> bool {
    a.value == b.value
        && a.on == b.on
        && a.items.iter().eq(b.items.iter())
        && a.selected.iter().eq(b.selected.iter())
}

/// The new rows with the user's drafts kept. A draft stays while its field
/// is still editable with the same choices; it stops being a change once
/// the platform reports the same value.
pub fn merge(
    rows: &[(Slot, StreamFieldView)],
    drafts: &[StreamFieldView],
) -> Vec<(Slot, StreamFieldView)> {
    rows.iter()
        .map(|(slot, row)| {
            let draft = drafts.iter().find(|draft| {
                draft.key == row.key
                    && draft.changed
                    && row.editable
                    && draft.choices.iter().eq(row.choices.iter())
            });
            let mut view = row.clone();
            if let Some(draft) = draft {
                view.value = draft.value.clone();
                view.items = draft.items.clone();
                view.selected = draft.selected.clone();
                view.current = draft.current;
                view.on = draft.on;
                view.changed = !same(&view, row);
            }
            (*slot, view)
        })
        .collect()
}

/// One edit from the changed rows and a picked thumbnail.
pub fn edit<'a>(
    drafts: impl Iterator<Item = &'a StreamFieldView>,
    thumbnail: Option<Vec<u8>>,
) -> StreamEdit {
    let mut edit = StreamEdit {
        thumbnail,
        ..Default::default()
    };
    for draft in drafts.filter(|draft| draft.changed) {
        let value = || Some(draft.value.trim().to_owned());
        let chosen = || {
            draft
                .selected
                .iter()
                .enumerate()
                .filter(|(_, on)| *on)
                .map(|(at, _)| at)
        };
        match draft.key.as_str() {
            "title" => edit.title = value(),
            "category" => edit.category = value(),
            "language" => {
                edit.language = chosen()
                    .next()
                    .and_then(|at| draft.items.row_data(at))
                    .map(String::from)
            }
            "description" => edit.description = value(),
            "tags" => edit.tags = Some(draft.items.iter().map(String::from).collect()),
            "visibility" => edit.visibility = chosen().next().map(|at| VISIBILITY[at].0),
            "labels" => {
                let ids: Vec<_> = draft.items.iter().collect();
                edit.labels = Some(
                    chosen()
                        .filter_map(|at| ids.get(at).map(|id| id.to_string()))
                        .collect(),
                );
            }
            "branded" => edit.branded = Some(draft.on),
            _ => {}
        }
    }
    edit
}

/// Add a tag unless it is blank or already there, case ignored.
pub fn add_item(view: &mut StreamFieldView, item: &str) {
    let item = item.trim();
    let mut items: Vec<SharedString> = view.items.iter().collect();
    if !item.is_empty() && !items.iter().any(|seen| seen.eq_ignore_ascii_case(item)) {
        items.push(item.into());
        view.items = list(items);
    }
}

pub fn remove_item(view: &mut StreamFieldView, at: usize) {
    let mut items: Vec<SharedString> = view.items.iter().collect();
    if at < items.len() {
        items.remove(at);
        view.items = list(items);
    }
}

/// A choice field selects one choice; a multi field switches one.
pub fn choose(view: &mut StreamFieldView, at: usize) {
    let mut selected: Vec<bool> = view.selected.iter().collect();
    if at >= selected.len() {
        return;
    }
    if view.kind == FieldKind::Multi {
        selected[at] = !selected[at];
    } else {
        selected
            .iter_mut()
            .enumerate()
            .for_each(|(i, on)| *on = i == at);
        view.current = at as i32;
    }
    view.selected = list(selected);
}

/// How long the broadcast runs, as hours and minutes.
pub fn uptime(started_ms: i64, now_ms: i64) -> String {
    let minutes = (now_ms - started_ms).max(0) / 60_000;
    format!("{}:{:02}", minutes / 60, minutes % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gdv_core::{SourceId, StreamCapabilities, StreamField, StreamFields};

    fn source(edit: Vec<StreamEditField>) -> StreamSource {
        StreamSource {
            source_id: SourceId(1),
            adapter_id: "test".into(),
            stream: StreamCapabilities {
                read: vec![StreamField::Title, StreamField::Likes, StreamField::Labels],
                edit,
                labels: vec!["Gambling".into(), "SexualThemes".into()],
                thumbnail_max_bytes: None,
            },
            fields: StreamFields {
                title: Some("Night stream".into()),
                likes: Some(7),
                labels: Some(vec!["Gambling".into()]),
                visibility: Some(StreamVisibility::Unlisted),
                ..Default::default()
            },
        }
    }

    fn keys(rows: &[(Slot, StreamFieldView)]) -> Vec<(Slot, String, bool)> {
        rows.iter()
            .map(|(slot, row)| (*slot, row.key.to_string(), row.editable))
            .collect()
    }

    #[test]
    fn a_read_only_source_shows_only_reported_values() {
        let rows = rows(&source(vec![]), true, &Locale::new("en"));
        assert_eq!(
            keys(&rows),
            [
                (Slot::Top, "title".into(), false),
                (Slot::Short, "visibility".into(), false),
                (Slot::Long, "labels".into(), false),
            ]
        );
        let visibility = &rows[1].1;
        assert_eq!(visibility.choices.iter().collect::<Vec<_>>(), ["Unlisted"]);
        let labels = &rows[2].1;
        assert_eq!(labels.items.iter().collect::<Vec<_>>(), ["Gambling"]);
        assert_eq!(labels.choices.iter().collect::<Vec<_>>(), ["Gambling"]);
    }

    #[test]
    fn editable_fields_show_empty_and_edits_carry_only_changes() {
        let all = vec![
            StreamEditField::Title,
            StreamEditField::Category,
            StreamEditField::Tags,
            StreamEditField::Visibility,
            StreamEditField::Labels,
            StreamEditField::Branded,
        ];
        // A disconnected source edits nothing.
        assert!(rows(&source(all.clone()), false, &Locale::new("en"))
            .iter()
            .all(|(_, row)| !row.editable));
        let original = rows(&source(all), true, &Locale::new("en"));
        assert_eq!(
            keys(&original),
            [
                (Slot::Top, "title".into(), true),
                (Slot::Top, "category".into(), true),
                (Slot::Short, "visibility".into(), true),
                (Slot::Short, "branded".into(), true),
                (Slot::Long, "tags".into(), true),
                (Slot::Long, "labels".into(), true),
            ]
        );
        let mut drafts: Vec<_> = original.iter().map(|(_, row)| row.clone()).collect();
        let edits = [
            |row: &mut StreamFieldView| row.value = " New title ".into(),
            |row: &mut StreamFieldView| choose(row, 0),
            |row: &mut StreamFieldView| add_item(row, " Art "),
            |row: &mut StreamFieldView| choose(row, 1),
        ];
        for (key, change) in ["title", "visibility", "tags", "labels"]
            .into_iter()
            .zip(edits)
        {
            let row = drafts.iter_mut().find(|row| row.key == key).unwrap();
            change(row);
            row.changed = true;
        }
        let edit = edit(drafts.iter(), None);
        assert_eq!(
            edit,
            StreamEdit {
                title: Some("New title".into()),
                visibility: Some(StreamVisibility::Public),
                tags: Some(vec!["Art".into()]),
                labels: Some(vec!["Gambling".into(), "SexualThemes".into()]),
                ..Default::default()
            }
        );

        // A new report keeps the drafts; one the platform confirmed is no change.
        let mut confirmed = source(vec![StreamEditField::Title, StreamEditField::Tags]);
        confirmed.fields.tags = Some(vec!["Art".into()]);
        let fresh = rows(&confirmed, true, &Locale::new("en"));
        let merged = merge(&fresh, &drafts);
        let changed: Vec<_> = merged
            .iter()
            .filter(|(_, row)| row.changed)
            .map(|(_, row)| row.key.to_string())
            .collect();
        assert_eq!(changed, ["title"]);
    }

    #[test]
    fn language_is_a_named_choice_and_keeps_an_unknown_code() {
        let mut source = source(vec![StreamEditField::Language]);
        source.fields.language = Some("en-US".into());
        let rows = rows(&source, true, &Locale::new("en"));
        let mut view = rows
            .iter()
            .find(|(_, row)| row.key == "language")
            .unwrap()
            .1
            .clone();
        assert_eq!(view.choices.row_data(7).unwrap(), "English");
        assert_eq!(view.choices.iter().last().unwrap(), "en-US");
        assert_eq!(view.current, LANGUAGES.len() as i32);
        choose(&mut view, 5);
        view.changed = true;
        assert_eq!(edit([view].iter(), None).language.as_deref(), Some("de"));
    }

    #[test]
    fn tags_skip_blanks_and_repeats_and_uptime_counts_minutes() {
        let mut row = StreamFieldView::default();
        for tag in ["Art", " art ", "  ", "Coop"] {
            add_item(&mut row, tag);
        }
        remove_item(&mut row, 0);
        assert_eq!(row.items.iter().collect::<Vec<_>>(), ["Coop"]);
        assert_eq!(uptime(0, 2 * 3_600_000 + 14 * 60_000 + 59_000), "2:14");
        assert_eq!(uptime(10, 0), "0:00");
    }
}
