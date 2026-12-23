//! Standalone DOCX template compilation, strict data merging, signing-target
//! reservation, and PDF layout verification engine.
//!
//! # Overview
//!
//! [`Template::compile`] inspects an input `.docx` archive for safety, validates
//! the supported template subset, synthesizes an example JSON payload, and installs
//! invisible spacer markers for any standalone signing directives (`signature`,
//! `date`, `name`, `initials`).
//!
//! [`Template::render`] strictly validates the input JSON object against the active
//! branches of the template, merges the editable `.docx`, converts it to PDF via
//! `docxide-pdf`, and recovers verified post-layout coordinates for every active
//! signing target.

#![deny(missing_docs)]

mod error;
mod layout;
mod limits;
mod package;
mod rewrite;
mod syntax;

use std::collections::HashMap;

use docx_templating::{MissingValuePolicy, TemplateOptions};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub use crate::error::Error;
pub use crate::layout::convert_options;
use crate::syntax::CompiledPlan;
pub use paperrun_contract::{Field, Target};

/// Lowercase SHA-256 used for template identity and the output manifest.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    rewrite::hex_encode(&Sha256::digest(bytes))
}

/// A compiled, validated DOCX template ready for repeated rendering.
///
/// `Template` is immutable and safe to share across threads (`Send + Sync`).
#[derive(Debug)]
pub struct Template {
    plan: CompiledPlan,
    engine: MergeEngine,
}

#[derive(Debug)]
enum MergeEngine {
    /// Pre-parsed `docx-templating` template for fast repeated rendering.
    Prebuilt(Box<docx_templating::Template>),
    /// Prepared DOCX bytes containing floating text-box scalar fields that must be
    /// substituted per render before passing the archive to `docx-templating`.
    WithTextboxes(Vec<u8>),
}

/// Output of a verified merge and PDF render.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rendered {
    /// Merged editable `.docx` archive bytes.
    pub docx: Vec<u8>,
    /// Rendered `.pdf` bytes produced from `docx`.
    pub pdf: Vec<u8>,
    /// Post-layout signing field geometry recovered from the rendered PDF.
    pub fields: Vec<Field>,
    /// Non-fatal diagnostics such as missing fonts or off-page text.
    pub warnings: Vec<String>,
}

impl Template {
    /// Validates and compiles a DOCX template from raw `.docx` bytes.
    ///
    /// Clean, untagged Word documents compile cleanly and render with `{}`.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if the archive is oversized, encrypted, malformed, contains
    /// unsafe active content (macros, embedded objects, external resources, comments,
    /// tracked revisions, hidden text), or uses unsupported or invalid template syntax.
    pub fn compile(source: &[u8]) -> Result<Template, Error> {
        let inspected = package::inspect_package(source)?;
        let source_hash = sha256_hex(source);
        let plan = syntax::compile_plan(&source_hash, &inspected.tagged_paragraphs)?;

        let prepared = if inspected.tagged_paragraphs.is_empty() {
            source.to_vec()
        } else {
            rewrite::prepare_package(&inspected.entries, &plan.targets)?
        };

        let engine = if plan.has_textbox_tags {
            // Validate template structure against `docx-templating` now by substituting
            // placeholder text into floating text boxes on a scratch copy.
            let dummy_values = collect_textbox_placeholders(&plan);
            let scratch = rewrite::fill_textboxes(&prepared, &dummy_values)?;
            let _validated = build_docx_template(scratch)?;
            MergeEngine::WithTextboxes(prepared)
        } else {
            let compiled = build_docx_template(prepared)?;
            MergeEngine::Prebuilt(Box::new(compiled))
        };

        Ok(Template { plan, engine })
    }

    /// Merges `data` into the template, renders a PDF, and verifies all active
    /// signing targets in the post-layout display list.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if `data` is not a JSON object, is missing required values
    /// for active branches, violates type or expansion limits, or if layout fails or
    /// produces missing, duplicate, resized, out-of-page, or overlapping signing targets.
    pub fn render(&self, data: &Value) -> Result<Rendered, Error> {
        let evaluated = syntax::evaluate_plan(&self.plan, data)?;

        let rendered_docx = match &self.engine {
            MergeEngine::Prebuilt(tpl) => tpl
                .render(data)
                .map_err(|err| Error::render(format!("Template merge failed: {err}")))?,
            MergeEngine::WithTextboxes(prepared) => {
                let filled = rewrite::fill_textboxes(prepared, &evaluated.textbox_values)?;
                let tpl = build_docx_template(filled)?;
                tpl.render(data)
                    .map_err(|err| Error::render(format!("Template merge failed: {err}")))?
            }
        };

        let docx_bytes: Vec<u8> = rendered_docx.into();
        let verified =
            layout::convert_and_verify(&docx_bytes, &self.plan, &evaluated.active_targets)?;

        Ok(Rendered {
            docx: docx_bytes,
            pdf: verified.pdf,
            fields: verified.fields,
            warnings: verified.warnings,
        })
    }

    /// Returns a nested JSON example matching the template's inferred schema,
    /// including booleans for conditionals and a single example row for loops.
    ///
    /// Untagged documents return an empty JSON object (`{}`).
    #[must_use]
    pub fn example(&self) -> Value {
        self.plan.example.clone()
    }

    /// Returns all signing targets declared by this template in document order.
    #[must_use]
    pub fn targets(&self) -> Vec<Target> {
        self.plan
            .targets
            .iter()
            .map(syntax::TargetSpec::to_public)
            .collect()
    }
}

fn build_docx_template(bytes: Vec<u8>) -> Result<docx_templating::Template, Error> {
    let tpl = docx_templating::Template::from_bytes(bytes)
        .map_err(|err| Error::invalid_template(format!("Invalid template structure: {err}")))?;
    Ok(tpl.with_options(
        TemplateOptions::default()
            .missing_value_policy(MissingValuePolicy::Error)
            .headers_and_footers(true)
            .footnotes(true),
    ))
}

fn collect_textbox_placeholders(plan: &CompiledPlan) -> HashMap<String, String> {
    fn walk(nodes: &[syntax::Node], out: &mut HashMap<String, String>) {
        for node in nodes {
            match node {
                syntax::Node::Value { path, in_textbox } if *in_textbox => {
                    out.insert(path.clone(), "Example".to_owned());
                }
                syntax::Node::If { branches } => {
                    for (_, body) in branches {
                        walk(body, out);
                    }
                }
                syntax::Node::For { body, .. } => walk(body, out),
                _ => {}
            }
        }
    }

    let mut out = HashMap::new();
    for nodes in &plan.part_nodes {
        walk(nodes, &mut out);
    }
    out
}

// Ensure compiled templates and outputs can safely move and be shared across server threads.
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Template>();
    assert_send_sync::<Rendered>();
    assert_send_sync::<Field>();
    assert_send_sync::<Target>();
    assert_send_sync::<Error>();
};
