//! The title module of Nintendo Switch Sports for Nintendo Switch (`0100D2F00D5C0000`).
//!
//! The game is update 1.5.0 (v589824) on SDK 13.3.4, graphics NVN. The engine tree names its engine: sead / agl / gsys,
//! Havok. The engine family is `agl` (Nintendo EPD engine (sead, agl, gsys)). The modules are `main`, `subsdk0` and
//! `sdk`. This module holds what the engine tree knows of the game.
//!
//! The game builds without the engine ([`BuildHooks::standalone`]): the module holds the build IDs of v589824, the
//! shader split settings, the romfs marker and the run settings of the engine's `game.tsv`. The NVN function list is
//! not a hand list: the build reads the names from the modules' own strings (an empty list asks for that). All nine
//! services run on nxkit.
//!
//! The rewrite rules are data in `rules/0100D2F00D5C0000.toml`: the build row of v589824, 1 function-matched rule of
//! the game from `patches.py` and the engine's SDK-wide rules for the `sdk` module (15 rules: the node area of 62 MB
//! and the 2 MB alignment of large regions, one rule per reviewed implementation, and the 64 MB node area with the 32
//! MB alignment of the older VammManager). Left out: `MATCH_STUBS` of `patches.py`, code that the rule files have no
//! form for.
//!
//! Left out: the function-matched frame step stub of `main` (`MATCH_FRAME_STEP`): a stub is a list of steps, not a byte
//! cut, and no rule of this module describes it.
//!
//! `game.tsv` sets `fps_target 60`, which needs the frame step stub. Without the stub the module sets 0, the game's own
//! step, as the engine does for a build without its stub.
//!
//! The form of the shared font is left to the core default (the TTF itself): on SDK 13 the engine serves the BFTTF form
//! when `main` imports `ScalableFontEngineHelper::Decode`, and nobody checked the imports of this game.

use nxtitle::{
    BuildHooks, Evidence, Fact, GraphicsApi, Memory, Runtime, RuntimeHooks, Service, Settings,
    Standalone, Title, TitleId,
};

/// The title module.
pub struct Nss;

/// The one instance the registry lists.
pub static NSS: Nss = Nss;

const GAME_TSV: Evidence = Evidence::Recorded {
    source: "engine tree dm/games/0100D2F00D5C0000/game.tsv and the defaults of dm/games/game.py at 442acc37",
    read: "2026-12-02",
};

/// The run settings: the values of `game.tsv`, and for a key it does not set the defaults of `game.py`. The display version is the one of the build row of v589824.
///
/// `game.tsv` sets `fps_target 60`, which needs the frame step stub. Without the stub the module sets 0, the game's own
/// step, as the engine does for a build without its stub.
const SETTINGS: Fact<Settings> = Fact::new(
    Settings {
        memory: Memory {
            reserve: 0x1_0000_0000,
            alias: 0x1000_0000,
            stack: 0x1000_0000,
            app_pool: 0xCD50_0000,
            used: 0x520_0000,
            system_resource: 0x0,
            ..Settings::DEFAULT.memory
        },
        display_versions: &[("2f6883e890a578ce341bf36530f0883b", "1.5.0")],
        ..Settings::DEFAULT
    },
    GAME_TSV,
);

/// No list here: the build reads the NVN function names from the modules.
const NVN_FUNCTIONS: Fact<&'static str> = Fact::new(
    "",
    Evidence::Unverified {
        note: "the build lists the NVN function names in the read-only data of the modules: what the game can fetch \
               through the NVN loader. A run that lists the fetched names checks the list.",
    },
);

impl BuildHooks for Nss {
    fn standalone(&self) -> Option<Standalone> {
        Some(Standalone {
            version: 589_824,
            modules: &[
                ("main", "2f6883e890a578ce341bf36530f0883b"),
                ("subsdk0", "4a95e8bc1a1b8d80e40287d7001d4bc4"),
                ("sdk", "e0cd89301c8e03122c0f0660daf27234"),
            ],
            nvn_functions: NVN_FUNCTIONS,
            shader_groups: "/BowlingReplay/=bowlingreplay /Parameter/=parameter /Model/=model /GameParameter/=gameparameter /Pack/=pack /Component/=component /Layout/=layout /Sound/=sound /Actor/=actor /Phive/=phive /Banc/=banc /System/=system /Bake/=bake /Sequence/=sequence /GolfSwing/=golfswing /Tex/=tex /Scene/=scene /Mals/=mals /Movie/=movie /NeuralNet/=neuralnet /Mii/=mii /AnimationEvent/=animationevent /CameraAnimation/=cameraanimation /RSDB/=rsdb",
            shader_groups_only: false,
            shader_note: "Nintendo Switch Sports shaders",
            shader_facts: None,
            romfs_marker: "/Movie/Staffroll_movie.mp4",
            settings: SETTINGS,
        })
    }

    fn rewrite_rules(&self) -> Option<&'static str> {
        Some(include_str!("../rules/0100D2F00D5C0000.toml"))
    }

    fn pipeline_seeds(&self) -> Option<&'static str> {
        Some(include_str!("../pipelines.seeds"))
    }
}

/// The game builds without the engine, so nxkit runs every service.
const NXKIT: Fact<Runtime> = Fact::new(
    Runtime::Nxkit,
    Evidence::Unverified {
        note: "the game has no engine path in a standalone build. A run of the game on the Mac checks each service.",
    },
);

impl RuntimeHooks for Nss {
    fn runtime(&self, _service: Service) -> Option<Fact<Runtime>> {
        Some(NXKIT)
    }
}

/// The graphics API of the game, as the games table of the engine tree names it.
const GRAPHICS: Fact<GraphicsApi> = Fact::new(
    GraphicsApi::Nvn,
    Evidence::Recorded {
        source: "engine tree dm/games/README.md at 442acc37: the Graphics column of the games table",
        read: "2026-12-02",
    },
);

impl Title for Nss {
    fn id(&self) -> TitleId {
        TitleId(0x0100_D2F0_0D5C_0000)
    }

    fn name(&self) -> &'static str {
        "Nintendo Switch Sports"
    }

    fn engine(&self) -> &'static str {
        "agl"
    }

    fn graphics(&self) -> Fact<GraphicsApi> {
        GRAPHICS
    }

    fn profile(&self) -> Option<&'static str> {
        Some(include_str!("../profile.toml"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nxb_profile::Profile;
    use nxb_rewrite::patches::PatchTable;

    #[test]
    fn profile_matches_the_module() {
        let p = Profile::from_toml(NSS.profile().unwrap_or_default()).unwrap();
        assert_eq!(p.title_id.as_deref(), Some(NSS.id().to_string().as_str()));
        assert_eq!(p.declared.title.as_deref(), Some(NSS.name()));
        assert_eq!(p.problems(), Vec::<String>::new());
    }

    #[test]
    fn standalone_data_is_complete() {
        let s = NSS.standalone().unwrap();
        assert_eq!(s.version, 589_824);
        assert_eq!(s.modules.len(), 3);
        assert!(s.modules.iter().all(|(_, id)| id.len() == 32));
        assert!(s.nvn_functions.value.is_empty());
        assert!(s.romfs_marker.is_empty() || s.romfs_marker.starts_with('/'));
        assert!(s.settings.evidence.is_checked());
        assert_eq!(s.settings.value.display_versions[0].0, s.modules[0].1);
        assert_eq!(NSS.graphics().value, GraphicsApi::Nvn);
    }

    #[test]
    fn the_rules_hold_the_build_row() {
        let text = NSS.rewrite_rules().unwrap();
        let t = PatchTable::from_toml(&[("t.toml".to_owned(), text.to_owned())]).unwrap();
        let s = NSS.standalone().unwrap();
        let row = &t.gbuild["0100D2F00D5C0000"][0];
        assert_eq!(row[1], format!("v{}", s.version));
        for (name, id) in s.modules {
            assert!(row.contains(&format!("{name}={id}")), "{name}");
        }
        assert_eq!(t.cuts.values().map(Vec::len).sum::<usize>(), 0);
        assert_eq!(t.caps.values().map(Vec::len).sum::<usize>(), 0);
        let rules = |m: &str| {
            t.rules
                .get("0100D2F00D5C0000")
                .and_then(|r| r.get(m))
                .map_or(0, Vec::len)
        };
        assert_eq!(rules("sdk"), 15);
        assert_eq!(rules("main") + rules("subsdk0"), 1);
        assert!(t.frame.is_empty());
        assert_eq!(
            text.matches("evidence = \"engine tree ").count(),
            text.matches("[[rule]]").count()
        );
    }

    #[test]
    fn nxkit_runs_every_service() {
        let on: Vec<Service> = Service::ALL
            .into_iter()
            .filter(|s| NSS.runtime(*s).map(|f| f.value) == Some(Runtime::Nxkit))
            .collect();
        assert_eq!(on, Service::ALL);
    }
}
