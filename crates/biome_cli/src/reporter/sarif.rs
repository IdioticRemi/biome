use crate::{DiagnosticsPayload, Execution, Reporter, ReporterVisitor, TraversalSummary};
use biome_console::{Console, ConsoleExt, markup};
use biome_diagnostics::display::SourceFile;
use biome_diagnostics::{Error, PrintDescription, Resource, Severity};
use camino::{Utf8Path, Utf8PathBuf};
use serde::Serialize;
use std::collections::BTreeMap;
use std::io;

pub struct SarifReporter {
    pub diagnostics_payload: DiagnosticsPayload,
    pub execution: Execution,
    pub verbose: bool,
    pub working_directory: Option<Utf8PathBuf>,
}

impl Reporter for SarifReporter {
    fn write(self, visitor: &mut dyn ReporterVisitor) -> io::Result<()> {
        visitor.report_diagnostics(
            &self.execution,
            self.diagnostics_payload,
            self.verbose,
            self.working_directory.as_deref(),
        )?;
        Ok(())
    }
}

pub(crate) struct SarifReporterVisitor<'a>(pub(crate) &'a mut dyn Console);

impl ReporterVisitor for SarifReporterVisitor<'_> {
    fn report_summary(
        &mut self,
        _execution: &Execution,
        _summary: TraversalSummary,
        _verbose: bool,
    ) -> io::Result<()> {
        Ok(())
    }

    fn report_diagnostics(
        &mut self,
        _execution: &Execution,
        payload: DiagnosticsPayload,
        verbose: bool,
        _working_directory: Option<&Utf8Path>,
    ) -> io::Result<()> {
        let mut rules: BTreeMap<&str, SarifRule> = BTreeMap::new();
        let mut results: Vec<SarifResult> = Vec::new();

        for diagnostic in &payload.diagnostics {
            if diagnostic.severity() >= payload.diagnostic_level {
                if diagnostic.tags().is_verbose() && !verbose {
                    continue;
                }
                if let Some(sarif_result) = diagnostic_to_sarif_result(diagnostic, &mut rules) {
                    results.push(sarif_result);
                }
            }
        }

        let tool = SarifTool {
            driver: SarifDriver {
                name: "Biome",
                semantic_version: option_env!("BIOME_VERSION").unwrap_or("0.0.0"),
                information_uri: "https://biomejs.dev",
                rules: rules.into_values().collect(),
            },
        };

        let run = SarifRun { tool, results };

        let report = SarifReport {
            schema: "https://docs.oasis-open.org/sarif/sarif/v2.1.0/errata01/os/schemas/sarif-schema-2.1.0.json",
            version: "2.1.0",
            runs: vec![run],
        };

        let result = serde_json::to_string_pretty(&report)?;

        self.0.log(markup! {
            {result}
        });

        Ok(())
    }
}

fn diagnostic_to_sarif_result<'a>(
    diagnostic: &'a Error,
    rules: &mut BTreeMap<&'a str, SarifRule<'a>>,
) -> Option<SarifResult<'a>> {
    let category = diagnostic.category()?;
    let rule_id = category.name();

    // Add rule to the rules map if not already present
    rules.entry(rule_id).or_insert_with(|| SarifRule {
        id: rule_id,
        short_description: SarifMessage {
            text: rule_id.to_string(),
        },
        help_uri: category.link().map(String::from),
    });

    let message = PrintDescription(diagnostic).to_string();
    let location = diagnostic.location();

    let locations = if let (Some(span), Some(source_code), Some(resource)) =
        (location.span, location.source_code, location.resource)
    {
        let path = match resource {
            Resource::File(file) => Some(file),
            _ => None,
        }
        .unwrap_or_default();

        let source = SourceFile::new(source_code);
        let start = source.location(span.start()).ok()?;
        let end = source.location(span.end()).ok()?;

        vec![SarifLocation {
            physical_location: SarifPhysicalLocation {
                artifact_location: SarifArtifactLocation {
                    uri: path.to_string(),
                },
                region: SarifRegion {
                    start_line: start.line_number.get(),
                    start_column: start.column_number.get(),
                    end_line: end.line_number.get(),
                    end_column: end.column_number.get(),
                },
            },
        }]
    } else {
        vec![]
    };

    Some(SarifResult {
        rule_id,
        level: severity_to_sarif_level(diagnostic.severity()),
        message: SarifMessage { text: message },
        locations,
    })
}

fn severity_to_sarif_level(severity: Severity) -> &'static str {
    match severity {
        Severity::Hint | Severity::Information => "note",
        Severity::Warning => "warning",
        Severity::Error | Severity::Fatal => "error",
    }
}

/// SARIF (Static Analysis Results Interchange Format) report.
/// See https://docs.oasis-open.org/sarif/sarif/v2.1.0/sarif-v2.1.0.html
#[derive(Serialize)]
struct SarifReport<'a> {
    #[serde(rename = "$schema")]
    schema: &'static str,
    version: &'static str,
    runs: Vec<SarifRun<'a>>,
}

#[derive(Serialize)]
struct SarifRun<'a> {
    tool: SarifTool<'a>,
    results: Vec<SarifResult<'a>>,
}

#[derive(Serialize)]
struct SarifTool<'a> {
    driver: SarifDriver<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifDriver<'a> {
    name: &'static str,
    semantic_version: &'static str,
    information_uri: &'static str,
    rules: Vec<SarifRule<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifRule<'a> {
    id: &'a str,
    short_description: SarifMessage,
    #[serde(skip_serializing_if = "Option::is_none")]
    help_uri: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifResult<'a> {
    rule_id: &'a str,
    level: &'static str,
    message: SarifMessage,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    locations: Vec<SarifLocation>,
}

#[derive(Serialize)]
struct SarifMessage {
    text: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifLocation {
    physical_location: SarifPhysicalLocation,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifPhysicalLocation {
    artifact_location: SarifArtifactLocation,
    region: SarifRegion,
}

#[derive(Serialize)]
struct SarifArtifactLocation {
    uri: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifRegion {
    start_line: usize,
    start_column: usize,
    end_line: usize,
    end_column: usize,
}
