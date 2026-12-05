//! Tantivy schema definition, tokenizer registration, and document serialization helpers.

use std::collections::HashSet;

use dok3_analyzer::SectionCandidate;
use dok3_core::Dok3Error;
use dok3_domain::Document;
use serde::{Deserialize, Serialize};
use tantivy::schema::{
    Field, IndexRecordOption, STORED, STRING, Schema, TextFieldIndexing, TextOptions, Value,
};
use tantivy::tokenizer::RemoveLongFilter;
use tantivy::{Index, TantivyDocument};

use crate::tokenizer::{GramTokenizer, TextTokenizer};

/// Increment when index field definitions or tokenizers change incompatibly.
pub const SCHEMA_VERSION: u32 = 6;
/// Tokenizer name for general words and code identifier segments.
pub const TOKENIZER_TEXT: &str = "dok3_text_v2";
/// Tokenizer name for 2-3 character n-gram partial matching.
pub const TOKENIZER_NGRAM: &str = "dok3_ngram_v2";

/// Tantivy field handles bound to a schema.
#[derive(Debug, Clone, Copy)]
pub struct IndexFields {
    pub document_id: Field,
    pub revision_id: Field,
    pub source_id: Field,
    pub acl_scope: Field,
    pub category: Field,
    pub topic: Field,
    pub language: Field,
    pub tag_exact: Field,
    pub title: Field,
    pub title_chosung: Field,
    pub summary: Field,
    pub tags_text: Field,
    pub symbols: Field,
    pub identifier_exact: Field,
    pub path_text: Field,
    /// Unanalyzed (STRING) copy of the document's relative path, used for exact
    /// path batch lookups (`POST /api/v1/files`). Mirrors an Elasticsearch
    /// `keyword` sub-field next to the analyzed `path_text`.
    pub path_exact: Field,
    pub body: Field,
    pub body_ngram: Field,
    pub hit_payload: Field,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StoredSectionMeta {
    pub section_id: String,
    pub heading: String,
    #[serde(default)]
    pub line_start: usize,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StoredHitMeta {
    pub source: String,
    pub tag: String,
    pub tags: Vec<String>,
    pub date: Option<String>,
    pub sample_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    pub matched_section_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<StoredSectionMeta>,
    pub snippet_source: String,
}

/// Builds the Tantivy schema and returns typed field handles.
#[must_use]
pub fn build_schema() -> (Schema, IndexFields) {
    let mut builder = Schema::builder();

    let text_indexed = TextOptions::default().set_indexing_options(
        TextFieldIndexing::default()
            .set_tokenizer(TOKENIZER_TEXT)
            .set_index_option(IndexRecordOption::WithFreqsAndPositions),
    );
    let ngram_indexed = TextOptions::default().set_indexing_options(
        TextFieldIndexing::default()
            .set_tokenizer(TOKENIZER_NGRAM)
            .set_index_option(IndexRecordOption::Basic),
    );

    let fields = IndexFields {
        document_id: builder.add_text_field("document_id", STRING | STORED),
        revision_id: builder.add_text_field("revision_id", STRING | STORED),
        source_id: builder.add_text_field("source_id", STRING | STORED),
        acl_scope: builder.add_text_field("acl_scope", STRING | STORED),
        category: builder.add_text_field("category", STRING | STORED),
        topic: builder.add_text_field("topic", STRING | STORED),
        language: builder.add_text_field("language", STRING | STORED),
        tag_exact: builder.add_text_field("tag_exact", STRING),
        title: builder.add_text_field("title", text_indexed.clone().set_stored()),
        title_chosung: builder.add_text_field("title_chosung", text_indexed.clone()),
        summary: builder.add_text_field("summary", text_indexed.clone().set_stored()),
        tags_text: builder.add_text_field("tags_text", text_indexed.clone()),
        symbols: builder.add_text_field("symbols", text_indexed.clone()),
        identifier_exact: builder.add_text_field("identifier_exact", STRING),
        path_text: builder.add_text_field("path_text", text_indexed.clone()),
        path_exact: builder.add_text_field("path_exact", STRING | STORED),
        body: builder.add_text_field("body", text_indexed.set_stored()),
        body_ngram: builder.add_text_field("body_ngram", ngram_indexed),
        hit_payload: builder.add_text_field("hit_payload", STORED),
    };

    (builder.build(), fields)
}

/// Matches the character set used for code identifiers by impact clients.
pub(crate) fn is_identifier_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '$')
}

/// Registers the schema's versioned text and n-gram tokenizers.
pub(crate) fn register_tokenizers(index: &Index) {
    let text = tantivy::tokenizer::TextAnalyzer::builder(TextTokenizer)
        .filter(RemoveLongFilter::limit(128))
        .build();
    index.tokenizers().register(TOKENIZER_TEXT, text);
    index.tokenizers().register(TOKENIZER_NGRAM, GramTokenizer);
}

pub(crate) fn to_tantivy_document(
    fields: &IndexFields,
    doc: &Document,
) -> Result<TantivyDocument, Dok3Error> {
    let body_text = effective_body(doc);
    let snippet_source = build_snippet_source(doc, body_text);
    let sections = bounded_section_meta(&doc.sections);
    let candidates: Vec<SectionCandidate<'_>> = sections
        .iter()
        .map(|s| SectionCandidate {
            section_id: &s.section_id,
            heading: &s.heading,
            body: &s.body,
        })
        .collect();
    let default_section =
        dok3_analyzer::select_matched_section_id("", &candidates).map(str::to_string);
    let meta = StoredHitMeta {
        source: doc.source.clone(),
        tag: doc.tag.clone(),
        tags: doc.tags.clone(),
        date: doc.date.clone(),
        sample_path: doc.sample_path.clone(),
        topic: doc.topic.clone(),
        matched_section_id: default_section,
        sections,
        snippet_source,
    };
    let payload_json = serde_json::to_string(&meta)
        .map_err(|e| Dok3Error::Index(format!("failed to encode stored hit metadata: {e}")))?;

    let mut tv = TantivyDocument::default();
    tv.add_text(fields.document_id, doc.id.as_str());
    tv.add_text(fields.revision_id, doc.revision_id.as_str());
    tv.add_text(fields.source_id, doc.source_id.as_str());
    tv.add_text(fields.acl_scope, doc.acl_scope.to_string());
    tv.add_text(fields.category, &doc.category);
    if let Some(topic) = doc
        .topic
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        tv.add_text(fields.topic, topic.to_lowercase());
    }
    tv.add_text(fields.language, doc.language.trim().to_lowercase());
    for tag in &doc.tags {
        let trimmed = tag.trim().to_lowercase();
        if !trimmed.is_empty() {
            tv.add_text(fields.tag_exact, &trimmed);
        }
    }
    tv.add_text(fields.title, &doc.title);
    let mut chosung_source = doc.title.clone();
    for sec in &doc.sections {
        if !sec.heading.trim().is_empty() {
            chosung_source.push(' ');
            chosung_source.push_str(&sec.heading);
        }
    }
    let chosung = dok3_analyzer::extract_chosung(&chosung_source);
    if !chosung.is_empty() {
        tv.add_text(fields.title_chosung, &chosung);
    }
    tv.add_text(fields.summary, &doc.summary);

    let tags_combined = doc
        .tags
        .iter()
        .chain(doc.keywords.iter())
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" ");
    if !tags_combined.trim().is_empty() {
        tv.add_text(fields.tags_text, &tags_combined);
    }

    let mut identifiers = HashSet::new();
    for identifier in doc
        .body
        .split(|ch| !is_identifier_char(ch))
        .filter(|term| !term.is_empty() && term.len() <= 128)
    {
        let term = identifier.to_ascii_lowercase();
        if identifiers.insert(term.clone()) {
            tv.add_text(fields.identifier_exact, &term);
        }
    }

    let symbols_combined = doc
        .sections
        .iter()
        .map(|s| s.heading.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    if !symbols_combined.trim().is_empty() {
        tv.add_text(fields.symbols, &symbols_combined);
    }

    let raw_path = doc
        .sample_path
        .as_deref()
        .unwrap_or(doc.source_uri.as_str());
    if !raw_path.trim().is_empty() {
        // Exact (unanalyzed) path key for batch lookups.
        tv.add_text(fields.path_exact, raw_path);
    }
    let spaced_path = raw_path.replace(['/', '.', '-', '_'], " ");
    let path_combined = format!("{raw_path} {spaced_path}");
    if !path_combined.trim().is_empty() {
        tv.add_text(fields.path_text, &path_combined);
    }

    tv.add_text(fields.body, body_text);
    let ngram_input = format!("{} {} {}", doc.title, doc.summary, body_text);
    tv.add_text(fields.body_ngram, &ngram_input);
    tv.add_text(fields.hit_payload, &payload_json);
    Ok(tv)
}

const MAX_STORED_SECTION_CHARS: usize = 8_192;
const MAX_TOTAL_STORED_SECTION_CHARS: usize = 65_536;

/// Stores every section id and heading, but bounds body text per section and per document.
fn bounded_section_meta(sections: &[dok3_domain::DocumentSection]) -> Vec<StoredSectionMeta> {
    let mut remaining = MAX_TOTAL_STORED_SECTION_CHARS;
    sections
        .iter()
        .map(|s| {
            let body: String = s
                .body
                .chars()
                .take(MAX_STORED_SECTION_CHARS.min(remaining))
                .collect();
            remaining = remaining.saturating_sub(body.chars().count());
            StoredSectionMeta {
                section_id: s.section_id.as_str().to_string(),
                heading: s.heading.clone(),
                line_start: s.line_start,
                body,
            }
        })
        .collect()
}

pub(crate) fn read_stored_str(doc: &TantivyDocument, field: Field) -> &str {
    doc.get_first(field)
        .and_then(|v| v.as_str())
        .unwrap_or_default()
}

fn effective_body(doc: &Document) -> &str {
    if doc.body.trim().is_empty() {
        doc.markdown.as_deref().unwrap_or("")
    } else {
        doc.body.as_str()
    }
}

fn build_snippet_source(doc: &Document, body_text: &str) -> String {
    let summary = doc.summary.trim();
    let body = body_text.trim();
    match (summary.is_empty(), body.is_empty()) {
        (true, true) => String::new(),
        (true, false) => body.to_string(),
        (false, true) => summary.to_string(),
        (false, false) => format!("{summary} {body}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dok3_domain::{DocumentSection, SectionId};

    #[test]
    fn section_meta_total_body_is_bounded_but_keeps_all_headings() {
        let sections: Vec<DocumentSection> = (0..20)
            .map(|i| DocumentSection {
                section_id: SectionId::new(format!("sec-{i}")),
                heading: format!("Heading {i}"),
                anchor: format!("sec-{i}"),
                order: i,
                line_start: i,
                line_end: i + 1,
                body: "x".repeat(10_000),
            })
            .collect();
        let meta = bounded_section_meta(&sections);
        assert_eq!(meta.len(), 20);
        assert!(meta.iter().enumerate().all(|(i, m)| {
            m.section_id == format!("sec-{i}") && m.heading == format!("Heading {i}")
        }));
        let total: usize = meta.iter().map(|m| m.body.chars().count()).sum();
        assert_eq!(total, MAX_TOTAL_STORED_SECTION_CHARS);
        assert!(meta[0].body.chars().count() <= MAX_STORED_SECTION_CHARS);
        assert!(meta[19].body.is_empty());
    }
}
