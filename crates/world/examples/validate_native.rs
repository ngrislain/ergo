//! Read-only validation of a complete local export using the publication load
//! profile. The server separately checks the current affected world domain.
use anyhow::{Context, Result, ensure};

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    ensure!(
        (args.len() == 3
            || args.len() == 4
                && ["--client-proof", "--sparse-client-proof"].contains(&args[3].as_str())
            || args.len() == 6 && args[3] == "--compression-load")
            && args[0] == "--library",
        "Usage: validate_native --library LIBRARY.json CONSTRUCTION.json [--client-proof | --sparse-client-proof | --compression-load X_G Z_G]"
    );
    // The same synthesized part library the server installs supplies masses,
    // bounds and connectors; there is no built-in fallback.
    ergo_world::part_library::install_json(
        &std::fs::read(&args[1]).with_context(|| format!("Read {}", args[1]))?,
    )?;
    // A native construction, a materialized export or a shared workspace response.
    let mut scene = {
        let bytes = std::fs::read(&args[2])?;
        let mut raw: serde_json::Value = serde_json::from_slice(&bytes)?;
        if raw["format"] == ergo_world::storage::FORMAT {
            drop(raw);
            ergo_world::storage::decode(&bytes)?
        } else if let Some(scene) = raw.get_mut("scene") {
            serde_json::from_value(scene.take())?
        } else {
            serde_json::from_value(raw)?
        }
    };
    let measurements = ergo_world::physical::ConnectionMeasurements::default();
    if args.len() == 4 {
        measurements.normalize_scene(&mut scene)?;
        let proof = ergo_world::validation::prove_publication_with_encoding(
            &scene.bricks,
            scene.joints,
            &scene.fixed_bricks,
            Default::default(),
            &measurements,
            args[3] == "--sparse-client-proof",
        )?;
        println!(
            "{}",
            serde_json::json!({"brick_count":scene.bricks.len(),"verified_load_cases":proof.cases.len(),"published":false})
        );
        return Ok(());
    }
    if args.len() == 6 {
        let load = glam::DVec2::new(args[4].parse()?, args[5].parse()?);
        measurements.normalize_scene(&mut scene)?;
        let issue = ergo_world::validation::compression_issue_at_load(
            &scene.bricks,
            Default::default(),
            &measurements,
            load,
        )?;
        println!(
            "{}",
            serde_json::json!({"load_g":load.to_array(),"compression_issue":issue,"published":false})
        );
        return Ok(());
    }
    let result =
        ergo_world::validation::validate_publication(&mut scene, Default::default(), &measurements);
    let value = match result {
        Ok(report) => {
            serde_json::json!({"execution":"native-ergo-world-static","brick_count":scene.bricks.len(),
                "overlap_free":true,"static_under_current_joint_model":true,"validation_state":"certified","publication_ready":true,
                "stability_report":report,"published":false})
        }
        Err(error) => {
            let issue = ergo_world::validation::compression_issue(
                &scene.bricks,
                Default::default(),
                &measurements,
            )
            .ok()
            .flatten();
            serde_json::json!({"execution":"native-ergo-world-static","brick_count":scene.bricks.len(),
                "failure":error.to_string(),"validation_state":if error.downcast_ref::<ergo_world::equilibrium::Inconclusive>().is_some(){"inconclusive"}else{"rejected"},"publication_ready":false,"compression_issue":issue,"published":false})
        }
    };
    println!("{}", value);
    Ok(())
}
