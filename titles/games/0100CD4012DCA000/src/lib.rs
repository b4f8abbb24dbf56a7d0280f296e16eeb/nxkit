//! The title module of ROMANCE OF THE THREE KINGDOMS XIV with Power-Up Kit (Asia) for Nintendo Switch
//! (`0100CD4012DCA000`).
//!
//! The game is update 1.1.1 (v786432) on SDK 10.4.1, graphics NVN. The engine tree names its engine: Koei Tecmo's KTGL.
//! The engine family is `ktgl` (Koei Tecmo's KTGL). The modules are `main`, `subsdk0` and `sdk`. This module holds what
//! the engine tree knows of the game.
//!
//! The game builds without the engine ([`BuildHooks::standalone`]): the module holds the build IDs of v786432, the
//! shader split settings, the romfs marker and the run settings of the engine's `game.tsv`. The NVN function list is
//! not a hand list: the build reads the names from the modules' own strings (an empty list asks for that). All nine
//! services run on nxkit.
//!
//! The rewrite rules are data in `rules/0100CD4012DCA000.toml`: the build row of v786432 and the engine's SDK-wide
//! rules for the `sdk` module (15 rules: the node area of 62 MB and the 2 MB alignment of large regions, one rule per
//! reviewed implementation, and the 64 MB node area with the 32 MB alignment of the older VammManager).
//!
//! The shared font is the TTF itself: on SDK 10 and older the engine's rule serves it whatever `main` imports.

use nxtitle::{
    BuildHooks, Evidence, Fact, GraphicsApi, Memory, Runtime, RuntimeHooks, Service, Settings,
    Standalone, Title, TitleId,
};

/// The title module.
pub struct Rotk14puk;

/// The one instance the registry lists.
pub static ROTK14PUK: Rotk14puk = Rotk14puk;

const GAME_TSV: Evidence = Evidence::Recorded {
    source: "engine tree dm/games/0100CD4012DCA000/game.tsv and the defaults of dm/games/game.py at 442acc37",
    read: "2026-12-02",
};

const FONT_RULE: Evidence = Evidence::Recorded {
    source: "engine tree dm/host/hle_sdk16.c (font_skip) and dm/host/dm.h (DM_SDK_OLD) at 442acc37",
    read: "2026-12-02",
};

/// The run settings: the values of `game.tsv`, and for a key it does not set the defaults of `game.py`. The display version is the one of the build row of v786432.
const SETTINGS: Fact<Settings> = Fact::new(
    Settings {
        memory: Memory {
            reserve: 0x1_0000_0000,
            alias: 0x1000_0000,
            stack: 0x1000_0000,
            app_pool: 0xCD50_0000,
            used: 0x500_0000,
            system_resource: 0x0,
            ..Settings::DEFAULT.memory
        },
        display_versions: &[("33e595cff4fcb98133aec71353632f03", "1.1.1")],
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

impl BuildHooks for Rotk14puk {
    fn standalone(&self) -> Option<Standalone> {
        Some(Standalone {
            version: 786_432,
            modules: &[
                ("main", "33e595cff4fcb98133aec71353632f03"),
                ("subsdk0", "84e50460493a12f26100e5150fbff271"),
                ("sdk", "d9add76fc264863d85fbbd1d70076c76"),
            ],
            nvn_functions: NVN_FUNCTIONS,
            shader_groups: "/0002/=0002 /DLC_PATCH/=dlcpatch /0003/=0003 /0004/=0004 /0010_SC/=0010sc /0010_TC/=0010tc /0003_SC/=0003sc /0003_TC/=0003tc /0000/=0000 /0001_SC/=0001sc /0001_TC/=0001tc",
            shader_groups_only: false,
            shader_note: "ROMANCE OF THE THREE KINGDOMS XIV with Power-Up Kit (Asia) shaders",
            shader_facts: None,
            romfs_marker: "/0002/ScreenLayout.rdb.bin",
            settings: SETTINGS,
        })
    }

    fn rewrite_rules(&self) -> Option<&'static str> {
        Some(include_str!("../rules/0100CD4012DCA000.toml"))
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

impl RuntimeHooks for Rotk14puk {
    fn runtime(&self, _service: Service) -> Option<Fact<Runtime>> {
        Some(NXKIT)
    }

    /// SDK 10: the address of the shared font is the TTF itself, whatever `main` imports.
    fn shared_font_decode(&self) -> Option<Fact<bool>> {
        Some(Fact::new(false, FONT_RULE))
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

impl Title for Rotk14puk {
    fn id(&self) -> TitleId {
        TitleId(0x0100_CD40_12DC_A000)
    }

    fn name(&self) -> &'static str {
        "ROMANCE OF THE THREE KINGDOMS XIV with Power-Up Kit (Asia)"
    }

    fn engine(&self) -> &'static str {
        "ktgl"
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
        let p = Profile::from_toml(ROTK14PUK.profile().unwrap_or_default()).unwrap();
        assert_eq!(
            p.title_id.as_deref(),
            Some(ROTK14PUK.id().to_string().as_str())
        );
        assert_eq!(p.declared.title.as_deref(), Some(ROTK14PUK.name()));
        assert_eq!(p.problems(), Vec::<String>::new());
    }

    #[test]
    fn standalone_data_is_complete() {
        let s = ROTK14PUK.standalone().unwrap();
        assert_eq!(s.version, 786_432);
        assert_eq!(s.modules.len(), 3);
        assert!(s.modules.iter().all(|(_, id)| id.len() == 32));
        assert!(s.nvn_functions.value.is_empty());
        assert!(s.romfs_marker.is_empty() || s.romfs_marker.starts_with('/'));
        assert!(s.settings.evidence.is_checked());
        assert_eq!(s.settings.value.display_versions[0].0, s.modules[0].1);
        assert_eq!(ROTK14PUK.graphics().value, GraphicsApi::Nvn);
    }

    #[test]
    fn the_rules_hold_the_build_row() {
        let text = ROTK14PUK.rewrite_rules().unwrap();
        let t = PatchTable::from_toml(&[("t.toml".to_owned(), text.to_owned())]).unwrap();
        let s = ROTK14PUK.standalone().unwrap();
        let row = &t.gbuild["0100CD4012DCA000"][0];
        assert_eq!(row[1], format!("v{}", s.version));
        for (name, id) in s.modules {
            assert!(row.contains(&format!("{name}={id}")), "{name}");
        }
        assert_eq!(t.cuts.values().map(Vec::len).sum::<usize>(), 0);
        assert_eq!(t.caps.values().map(Vec::len).sum::<usize>(), 0);
        let rules = |m: &str| {
            t.rules
                .get("0100CD4012DCA000")
                .and_then(|r| r.get(m))
                .map_or(0, Vec::len)
        };
        assert_eq!(rules("sdk"), 15);
        assert_eq!(rules("main") + rules("subsdk0"), 0);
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
            .filter(|s| ROTK14PUK.runtime(*s).map(|f| f.value) == Some(Runtime::Nxkit))
            .collect();
        assert_eq!(on, Service::ALL);
    }
}
