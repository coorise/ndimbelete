//! Native macOS & Linux printing via CUPS (`lpstat` / `lp`).
//! - Mini(POS): sends raw ESC/POS bytes via `lp -d <printer> -o raw`.
//! - A4: renders PDF and sends it via `lp -d <printer> <pdf_path>`.

#![cfg(unix)]

use std::collections::HashSet;
use std::io::Write;
use std::process::{Command, Stdio};

use crate::models::AppSettings;
use super::escpos::{build_escpos, resolve_cols, resolve_cut_mode};
use super::receipt_pdf::{write_receipt_pdf, PrinterInfo, ReceiptPrintPayload};
use super::receipt_template::RenderedLine;

fn cups_cmd(bin: &str) -> Command {
    let mut cmd = Command::new(bin);
    // Force C locale so lpstat output format is consistent regardless of OS language (e.g. French macOS).
    cmd.env("LC_ALL", "C").env("LANG", "C");
    cmd
}

fn default_printer_name() -> Option<String> {
    let output = cups_cmd("lpstat").arg("-d").output().ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in stdout.lines() {
        if let Some((_, rhs)) = line.split_once("default destination:") {
            let name = rhs.trim();
            if !name.is_empty() {
                return Some(name.to_string());
            }
        }
    }
    None
}

/// List installed CUPS printers on macOS and Linux.
pub fn list_printers_unix() -> Result<Vec<PrinterInfo>, String> {
    let default_name = default_printer_name();
    let mut names: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    // Primary: `lpstat -a` lists all configured local CUPS queues (queue name is first whitespace token).
    let a_out = cups_cmd("lpstat")
        .arg("-a")
        .output()
        .map_err(|e| format!("Impossible d'exécuter lpstat (CUPS) : {e}"))?;

    if a_out.status.success() {
        let stdout = String::from_utf8_lossy(&a_out.stdout);
        for line in stdout.lines() {
            if let Some(name) = line.split_whitespace().next() {
                if !name.is_empty() && seen.insert(name.to_string()) {
                    names.push(name.to_string());
                }
            }
        }
    }

    // Secondary: `lpstat -e` also discovers network/AirPrint/Bonjour queues on macOS/CUPS 2.x.
    if let Ok(e_out) = cups_cmd("lpstat").arg("-e").output() {
        if e_out.status.success() {
            let stdout = String::from_utf8_lossy(&e_out.stdout);
            for line in stdout.lines() {
                let name = line.trim();
                if !name.is_empty() && seen.insert(name.to_string()) {
                    names.push(name.to_string());
                }
            }
        }
    }

    Ok(names
        .into_iter()
        .map(|name| {
            let is_default = default_name
                .as_deref()
                .map(|d| d == name)
                .unwrap_or(false);
            PrinterInfo { name, is_default }
        })
        .collect())
}

fn print_raw_bytes_cups(printer_name: &str, data: &[u8]) -> Result<(), String> {
    let mut child = cups_cmd("lp")
        .args(["-d", printer_name, "-o", "raw", "-t", "Recu NDIMBELENTE"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Impossible de lancer lp (CUPS) : {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(data)
            .map_err(|e| format!("Échec envoi des données ESC/POS à « {printer_name} » : {e}"))?;
    }

    let output = child
        .wait_with_output()
        .map_err(|e| format!("Erreur attente lp : {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!(
            "Échec impression RAW sur « {printer_name} » : {stderr}"
        ));
    }
    Ok(())
}

fn print_pdf_cups(
    printer_name: &str,
    payload: &ReceiptPrintPayload,
    settings: &AppSettings,
) -> Result<(), String> {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S-%3f");
    let tmp_path = std::env::temp_dir().join(format!("ndimbelente-print-{stamp}.pdf"));
    write_receipt_pdf(payload, settings, &tmp_path)?;

    let output = cups_cmd("lp")
        .args(["-d", printer_name, "-t", "Recu NDIMBELENTE"])
        .arg(&tmp_path)
        .output()
        .map_err(|e| format!("Impossible de lancer lp (CUPS) : {e}"))?;

    let _ = std::fs::remove_file(&tmp_path);

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!(
            "Échec impression PDF sur « {printer_name} » : {stderr}"
        ));
    }
    Ok(())
}

/// Print rendered receipt lines to the named CUPS printer (macOS / Linux).
pub fn print_receipt_lines(
    printer_name: &str,
    payload: &ReceiptPrintPayload,
    settings: &AppSettings,
    lines: &[RenderedLine],
) -> Result<(), String> {
    if payload.format.eq_ignore_ascii_case("mini") {
        let cols = resolve_cols(settings.receipt_mini_width_mm);
        let cut_mode = resolve_cut_mode(&settings.receipt_mini_auto_cut);
        let data = build_escpos(lines, cols, cut_mode);
        print_raw_bytes_cups(printer_name, &data)
    } else {
        print_pdf_cups(printer_name, payload, settings)
    }
}
