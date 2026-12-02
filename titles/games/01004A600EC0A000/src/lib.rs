//! The title module of Immortals Fenyx Rising for Nintendo Switch (`01004A600EC0A000`).
//!
//! The game is update 1.3.4 (v720896) on SDK 10.4.0, graphics NVN. The engine tree names its engine: Ubisoft Anvil,
//! Havok, Wwise. The engine family is `anvil` (Ubisoft Anvil). The modules are `main` and `sdk`. This module holds what
//! the engine tree knows of the game.
//!
//! The game builds without the engine ([`BuildHooks::standalone`]): the module holds the build IDs of v720896, the
//! shader split settings, the romfs marker and the run settings of the engine's `game.tsv`. The NVN function list is
//! not a hand list: the build reads the names from the modules' own strings (an empty list asks for that). All nine
//! services run on nxkit.
//!
//! The engine-wide code stub of Ubisoft Anvil in `dm/tools/engine_patches.py` (`MATCH_STUBS`: a barrier for the count
//! of the indirect culling) is not in the family `anvil`: the rule files have no form for a code stub.
//!
//! The rewrite rules are data in `rules/01004A600EC0A000.toml`: the build row of v720896 and the engine's SDK-wide
//! rules for the `sdk` module (15 rules: the node area of 62 MB and the 2 MB alignment of large regions, one rule per
//! reviewed implementation, and the 64 MB node area with the 32 MB alignment of the older VammManager).
//!
//! The shared font is the TTF itself: on SDK 10 and older the engine's rule serves it whatever `main` imports.

use nxtitle::{
    BuildHooks, Evidence, Fact, GraphicsApi, Memory, Runtime, RuntimeHooks, Service, Settings,
    Standalone, Title, TitleId,
};

/// The title module.
pub struct Fenyx;

/// The one instance the registry lists.
pub static FENYX: Fenyx = Fenyx;

const GAME_TSV: Evidence = Evidence::Recorded {
    source: "engine tree dm/games/01004A600EC0A000/game.tsv and the defaults of dm/games/game.py at 442acc37",
    read: "2026-12-02",
};

const FONT_RULE: Evidence = Evidence::Recorded {
    source: "engine tree dm/host/hle_sdk16.c (font_skip) and dm/host/dm.h (DM_SDK_OLD) at 442acc37",
    read: "2026-12-02",
};

/// The run settings: the values of `game.tsv`, and for a key it does not set the defaults of `game.py`. The display version is the one of the build row of v720896.
const SETTINGS: Fact<Settings> = Fact::new(
    Settings {
        memory: Memory {
            reserve: 0x1_4000_0000,
            alias: 0x1_1800_0000,
            stack: 0x1000_0000,
            app_pool: 0xCD50_0000,
            system_resource: 0x80_0000,
            ..Settings::DEFAULT.memory
        },
        display_versions: &[("70f3f6751d73c644bce904ccb414e35b", "1.3.4")],
        present_display: true,
        fps_target: 60,
        pad_layout: "full",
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

impl BuildHooks for Fenyx {
    fn standalone(&self) -> Option<Standalone> {
        Some(Standalone {
            version: 720_896,
            modules: &[
                ("main", "70f3f6751d73c644bce904ccb414e35b"),
                ("sdk", "fc02570343694bff3f20e87d6d0318d1"),
            ],
            nvn_functions: NVN_FUNCTIONS,
            shader_groups: "/videos/=videos /sounddata/=sounddata /dlc_44/=dlc44 /dlc_38/=dlc38 /dlc_43/=dlc43 /dlc_47/=dlc47 /dlc_48/=dlc48 /dlc_10/=dlc10 /dlc_11/=dlc11 /dlc_12/=dlc12 /dlc_18/=dlc18 /dlc_19/=dlc19 /dlc_20/=dlc20 /dlc_21/=dlc21 /dlc_22/=dlc22 /dlc_23/=dlc23 /dlc_25/=dlc25 /dlc_26/=dlc26 /dlc_27/=dlc27 /dlc_28/=dlc28 /dlc_29/=dlc29 /dlc_30/=dlc30 /dlc_40/=dlc40 /dlc_41/=dlc41",
            shader_groups_only: false,
            shader_note: "Immortals Fenyx Rising shaders",
            shader_facts: None,
            romfs_marker: "/DataNX_Orpheus_ext.forge",
            settings: SETTINGS,
        })
    }

    fn rewrite_rules(&self) -> Option<&'static str> {
        Some(include_str!("../rules/01004A600EC0A000.toml"))
    }
}

/// The game builds without the engine, so nxkit runs every service.
const NXKIT: Fact<Runtime> = Fact::new(
    Runtime::Nxkit,
    Evidence::Unverified {
        note: "the game has no engine path in a standalone build. A run of the game on the Mac checks each service.",
    },
);

impl RuntimeHooks for Fenyx {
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

impl Title for Fenyx {
    fn id(&self) -> TitleId {
        TitleId(0x0100_4A60_0EC0_A000)
    }

    fn name(&self) -> &'static str {
        "Immortals Fenyx Rising"
    }

    fn engine(&self) -> &'static str {
        "anvil"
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
        let p = Profile::from_toml(FENYX.profile().unwrap_or_default()).unwrap();
        assert_eq!(p.title_id.as_deref(), Some(FENYX.id().to_string().as_str()));
        assert_eq!(p.declared.title.as_deref(), Some(FENYX.name()));
        assert_eq!(p.problems(), Vec::<String>::new());
    }

    #[test]
    fn standalone_data_is_complete() {
        let s = FENYX.standalone().unwrap();
        assert_eq!(s.version, 720_896);
        assert_eq!(s.modules.len(), 2);
        assert!(s.modules.iter().all(|(_, id)| id.len() == 32));
        assert!(s.nvn_functions.value.is_empty());
        assert!(s.romfs_marker.is_empty() || s.romfs_marker.starts_with('/'));
        assert!(s.settings.evidence.is_checked());
        assert_eq!(s.settings.value.display_versions[0].0, s.modules[0].1);
        assert_eq!(FENYX.graphics().value, GraphicsApi::Nvn);
    }

    #[test]
    fn the_rules_hold_the_build_row() {
        let text = FENYX.rewrite_rules().unwrap();
        let t = PatchTable::from_toml(&[("t.toml".to_owned(), text.to_owned())]).unwrap();
        let s = FENYX.standalone().unwrap();
        let row = &t.gbuild["01004A600EC0A000"][0];
        assert_eq!(row[1], format!("v{}", s.version));
        for (name, id) in s.modules {
            assert!(row.contains(&format!("{name}={id}")), "{name}");
        }
        assert_eq!(t.cuts.values().map(Vec::len).sum::<usize>(), 0);
        assert_eq!(t.caps.values().map(Vec::len).sum::<usize>(), 0);
        let rules = |m: &str| {
            t.rules
                .get("01004A600EC0A000")
                .and_then(|r| r.get(m))
                .map_or(0, Vec::len)
        };
        assert_eq!(rules("sdk"), 15);
        assert_eq!(rules("main"), 0);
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
            .filter(|s| FENYX.runtime(*s).map(|f| f.value) == Some(Runtime::Nxkit))
            .collect();
        assert_eq!(on, Service::ALL);
    }
}
