//! Machines with AMD processors (SEV-SNP). The processor signs what the machine started with and one hash that was fixed
//! before, of a short document that names the setup. There is no log like on Intel's machines, so the document's other
//! claims, like the app's name, are only what the person who started the machine wrote there.

use crate::list::List;
use crate::{CLOCK, Open, compose, unlisted};
use anyhow::{Context, Result, bail, ensure};
use nearai_hardware::dstack::{Evidence, HardwareClaims, Prepared};
use nearai_hardware::snp::Collateral;
use nearai_hardware::{collateral_paths, verify_report};
use std::collections::BTreeMap;
use std::ops::Range;

/// The processor sets this bit once it has found the protection against Mior in place (AMD-SB-3059, November 10, 2026).
/// Mior lets whoever runs a machine fake its proof. The first place is from the start of the machine, the second from now.
const MIOR_BIT: u64 = 1 << 12;
const MIOR_PLACES: [usize; 2] = [0x1f8, 0x200];

/// Where the number is that the processor gives a machine when it starts.
const NUMBER: Range<usize> = 0x140..0x160;

/// The rest of the setup, as we read it on December 24, 2026: a script that fills the memory once before the programs
/// start, the names of the settings that may differ between machines, and switches like “no public logs”.
const FRAME: &str = "cedb9c2098bb65e5ace6c0f95c28e3c217e70322cf7e5a115a5a80585e347588";

/// Checks one machine and returns its own number and the version of its operating system.
pub fn check(
    proof: &str,
    app: &str,
    files: &BTreeMap<String, String>,
    statement: &[u8],
    list: &List,
    now: u64,
) -> Result<(String, String)> {
    let evidence = Evidence::decode(proof)?;
    let Prepared::SevSnp(report) = evidence.prepare()? else { bail!("It is of another kind") };
    let paths = collateral_paths(&report)?;
    let file = |path: &String| {
        hex::decode(files.get(path).with_context(|| format!("AMD’s file {path} is missing"))?).context("A file of AMD can’t be read")
    };
    let (crl, chain, vcek) =
        (file(&paths.crl_path)?, paths.chain_path.as_ref().map(file).transpose()?, paths.vcek_path.as_ref().map(file).transpose()?);
    // This also refuses debug mode and old firmware.
    let claims = verify_report(&report, Collateral { crl: &crl, chain: chain.as_deref(), vcek: vcek.as_deref() }, now + CLOCK)?;
    let (measured, said) = (hex::encode(claims.measurement), claims.report_data.to_vec());
    evidence.verify_deployment(&HardwareClaims::SevSnp(claims), app).context("The machine runs another setup")?;
    let system = judge(&report.report, &said, &measured, app, statement, list)?;
    Ok((hex::encode(report.report.get(NUMBER).context("It is too short")?), system))
}

/// Looks at what the processor has signed.
fn judge(report: &[u8], said: &[u8], measured: &str, app: &str, statement: &[u8], list: &List) -> Result<String> {
    ensure!(said == statement, "It is about another key or answers another question");
    ensure!(protected_against_mior(report), "The processor isn’t protected against the Mior attack");
    let system = list.amd_system(measured)?;
    let app = compose::App::read(app)?;
    list.setup_text(&app.compose, &app.allowed_envs)?;
    ensure!(app.frame(false) == FRAME, unlisted("the setup around the model’s programs"));
    list.note(Open::KeyServer);
    Ok(system)
}

fn protected_against_mior(report: &[u8]) -> bool {
    MIOR_PLACES.iter().all(|place| {
        let found = report.get(*place..place + 8).and_then(|bytes| bytes.try_into().ok()).map_or(0, u64::from_le_bytes);
        found & MIOR_BIT != 0
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::real::{self, assert_refused};
    use serde_json::Value;

    #[test]
    fn each_part_of_what_a_machine_signs_counts() {
        let evidence = real::evidence("kimi-k3.1-pro");
        let (statement, machine) = (real::statement(&evidence), &evidence.machines[0]);
        let Prepared::SevSnp(report) = Evidence::decode(machine.dstack.as_ref().unwrap()).unwrap().prepare().unwrap() else { panic!() };
        let list = |change: fn(&mut Value)| evidence.software.changed(&[], change).unwrap();
        // AMD's places for what the machine said and what it started with.
        let judge = |report: &[u8], app: &str, list: &List| {
            judge(report, &report[0x50..0x90], &hex::encode(&report[0x90..0xc0]), app, &statement, list)
        };
        let (real, app) = (&report.report[..], machine.app.as_str());

        let honest = list(|_| ());
        judge(real, app, &honest).unwrap();
        assert_eq!(honest.open(), [Open::KeyServer].into());
        let changed = |at: usize, bits: u8| {
            let mut report = real.to_vec();
            report[at] ^= bits;
            report
        };
        assert_refused(judge(&changed(0x50, 1), app, &honest), "about another key");
        assert_refused(judge(&changed(0x8f, 1), app, &honest), "answers another question");
        for place in MIOR_PLACES {
            assert_refused(judge(&changed(place + 1, 0x10), app, &honest), "Mior");
        }
        assert_refused(judge(&changed(0x90, 1), app, &honest), "the machine’s operating system");
        assert_refused(
            judge(real, &app.replacen("\"pre_launch_script\": \"", "\"pre_launch_script\": \"echo; ", 1), &honest),
            "the setup around",
        );
        let gone = |list: &mut Value| {
            let programs = list["images"].as_object_mut().unwrap().values_mut();
            programs
                .flat_map(|versions| versions.as_object_mut().unwrap().values_mut())
                .for_each(|version| version["revoked_at"] = "2026-12-24T00:00:00Z".into());
        };
        assert_refused(judge(real, app, &list(gone)), "NEAR has withdrawn this version");
        let refusal = judge(real, app, &list(|list| list["compose_files"] = serde_json::json!({})))
            .unwrap_err()
            .downcast::<crate::Refusal>()
            .unwrap();
        assert!(refusal.wanted.unwrap().ends_with("commits?sha=main&path=prod&per_page=12"));
    }

    #[test]
    fn mior_needs_the_protection_at_the_start_and_now() {
        let mut report = vec![0; 1184];
        assert!(!protected_against_mior(&report));
        report[0x1f9] = 0x10;
        assert!(!protected_against_mior(&report));
        report[0x201] = 0x10;
        assert!(protected_against_mior(&report));
        report[0x1f9] = 0xef;
        assert!(!protected_against_mior(&report));
        assert!(!protected_against_mior(&report[..0x204]));
    }
}
