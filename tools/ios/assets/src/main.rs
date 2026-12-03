//! Native asset producer for the private snapshot made by tools/ios/build-assets.sh.
mod guest;
mod shaders;

use nxkit_host::{Game, graphics::Graphics};
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn produce(run: &Path, work: &Path, out: &Path) -> Result<()> {
    let game = Game::parse(run, &fs::read_to_string(run.join("game.json"))?)?;
    if game.graphics != Graphics::Nvn || game.dylib != Path::new("nxgame.dylib") {
        return Err("expected one nxb NVN game using nxgame.dylib".into());
    }
    for module in &game.modules {
        let expected = format!("modules/{}.bin", module.name);
        if module.name.is_empty()
            || !module
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || module.image != Path::new(&expected)
        {
            return Err(format!("unexpected nxb module image for {}", module.name).into());
        }
    }
    let plan = shaders::Plan::read(run)?;
    guest::build(&game, work, &out.join("NxGame.framework/NxGame"))?;
    plan.build(work, &out.join("shaders"))
}

fn main() -> ExitCode {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [run, work, output] = args.as_slice() else {
        eprintln!("use tools/ios/build-assets.sh Game.app new-device-directory");
        return ExitCode::FAILURE;
    };
    match produce(run, work, output) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ios-assets: {e}");
            ExitCode::FAILURE
        }
    }
}
