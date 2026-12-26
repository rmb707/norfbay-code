//! `dstack` and `snp` are NEAR's files, unchanged. This one only lets `nb-attest` reach them.
#![allow(dead_code)]

pub mod dstack;
pub mod snp;

use snp::{Claims, Collateral, CollateralPaths, SnpReportEvidence};

/// The files of AMD's certificate service that go with this proof.
pub fn collateral_paths(proof: &SnpReportEvidence) -> anyhow::Result<CollateralPaths> {
    proof.collateral_paths()
}

/// What an AMD processor states about its machine, once its signature has been checked up to AMD.
pub fn verify_report(proof: &SnpReportEvidence, collateral: Collateral<'_>, now: u64) -> anyhow::Result<Claims> {
    proof.verify_report(collateral, now)
}
