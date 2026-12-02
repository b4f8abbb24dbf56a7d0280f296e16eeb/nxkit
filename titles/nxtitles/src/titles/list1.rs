//! Part 1 of the title modules, each behind its feature.
//!
//! `tools/gen_title_registry.py` writes this file from the folders. Do not edit it.

use nxtitle::Title;

/// Part 1 of the title modules, each behind its feature.
pub(crate) fn all() -> Vec<&'static dyn Title> {
    vec![
        #[cfg(feature = "rfgoa")]
        &nxgame_rfgoa::RFGOA,
        #[cfg(feature = "sokoban")]
        &nxgame_sokoban::SOKOBAN,
        #[cfg(feature = "splatoon2")]
        &nxgame_splatoon2::SPLATOON2,
        #[cfg(feature = "outerwilds")]
        &nxgame_outerwilds::OUTERWILDS,
        #[cfg(feature = "batmanac")]
        &nxgame_batmanac::BATMANAC,
        #[cfg(feature = "narutos4")]
        &nxgame_narutos4::NARUTOS4,
        #[cfg(feature = "vampcrawlers")]
        &nxgame_vampcrawlers::VAMPCRAWLERS,
        #[cfg(feature = "swbfcc")]
        &nxgame_swbfcc::SWBFCC,
        #[cfg(feature = "unrailed")]
        &nxgame_unrailed::UNRAILED,
        #[cfg(feature = "shantaegbc")]
        &nxgame_shantaegbc::SHANTAEGBC,
        #[cfg(feature = "greenhell")]
        &nxgame_greenhell::GREENHELL,
        #[cfg(feature = "rs2rots")]
        &nxgame_rs2rots::RS2ROTS,
        #[cfg(feature = "wwmi")]
        &nxgame_wwmi::WWMI,
        #[cfg(feature = "shinobiaov")]
        &nxgame_shinobiaov::SHINOBIAOV,
        #[cfg(feature = "clubhouse51")]
        &nxgame_clubhouse51::CLUBHOUSE51,
        #[cfg(feature = "shinchan")]
        &nxgame_shinchan::SHINCHAN,
        #[cfg(feature = "fenyx")]
        &nxgame_fenyx::FENYX,
        #[cfg(feature = "sonicfrontiers")]
        &nxgame_sonicfrontiers::SONICFRONTIERS,
        #[cfg(feature = "ryza2dx")]
        &nxgame_ryza2dx::RYZA2DX,
        #[cfg(feature = "yokaigakuen")]
        &nxgame_yokaigakuen::YOKAIGAKUEN,
        #[cfg(feature = "tomodachi")]
        &nxgame_tomodachi::TOMODACHI,
        #[cfg(feature = "legohp")]
        &nxgame_legohp::LEGOHP,
        #[cfg(feature = "pkfirered")]
        &nxgame_pkfirered::PKFIRERED,
        #[cfg(feature = "sdggcr")]
        &nxgame_sdggcr::SDGGCR,
        #[cfg(feature = "wwgit")]
        &nxgame_wwgit::WWGIT,
        #[cfg(feature = "shovelknight")]
        &nxgame_shovelknight::SHOVELKNIGHT,
        #[cfg(feature = "blueysnaps")]
        &nxgame_blueysnaps::BLUEYSNAPS,
        #[cfg(feature = "vc4")]
        &nxgame_vc4::VC4,
        #[cfg(feature = "tmntsf")]
        &nxgame_tmntsf::TMNTSF,
        #[cfg(feature = "digimonts")]
        &nxgame_digimonts::DIGIMONTS,
        #[cfg(feature = "cytusa")]
        &nxgame_cytusa::CYTUSA,
        #[cfg(feature = "drv3")]
        &nxgame_drv3::DRV3,
        #[cfg(feature = "so2r")]
        &nxgame_so2r::SO2R,
        #[cfg(feature = "gtasa")]
        &nxgame_gtasa::GTASA,
        #[cfg(feature = "rive")]
        &nxgame_rive::RIVE,
        #[cfg(feature = "narutos3")]
        &nxgame_narutos3::NARUTOS3,
        #[cfg(feature = "mcse")]
        &nxgame_mcse::MCSE,
        #[cfg(feature = "mcdungeons")]
        &nxgame_mcdungeons::MCDUNGEONS,
        #[cfg(feature = "oceanhorn2")]
        &nxgame_oceanhorn2::OCEANHORN2,
        #[cfg(feature = "bd2")]
        &nxgame_bd2::BD2,
        #[cfg(feature = "sonicrcw")]
        &nxgame_sonicrcw::SONICRCW,
        #[cfg(feature = "paranormasight")]
        &nxgame_paranormasight::PARANORMASIGHT,
        #[cfg(feature = "legomsh")]
        &nxgame_legomsh::LEGOMSH,
        #[cfg(feature = "monsterboy")]
        &nxgame_monsterboy::MONSTERBOY,
        #[cfg(feature = "overcooked2")]
        &nxgame_overcooked2::OVERCOOKED2,
        #[cfg(feature = "corekeeper")]
        &nxgame_corekeeper::COREKEEPER,
        #[cfg(feature = "vocisle")]
        &nxgame_vocisle::VOCISLE,
        #[cfg(feature = "usf2")]
        &nxgame_usf2::USF2,
        #[cfg(feature = "manualsamuel")]
        &nxgame_manualsamuel::MANUALSAMUEL,
        #[cfg(feature = "mahoyo")]
        &nxgame_mahoyo::MAHOYO,
        #[cfg(feature = "stray")]
        &nxgame_stray::STRAY,
        #[cfg(feature = "alieniso")]
        &nxgame_alieniso::ALIENISO,
        #[cfg(feature = "ngragebound")]
        &nxgame_ngragebound::NGRAGEBOUND,
        #[cfg(feature = "mv2")]
        &nxgame_mv2::MV2,
        #[cfg(feature = "xenoverse2")]
        &nxgame_xenoverse2::XENOVERSE2,
        #[cfg(feature = "curious")]
        &nxgame_curious::CURIOUS,
        #[cfg(feature = "sifu")]
        &nxgame_sifu::SIFU,
        #[cfg(feature = "dmc3")]
        &nxgame_dmc3::DMC3,
        #[cfg(feature = "aceangler")]
        &nxgame_aceangler::ACEANGLER,
        #[cfg(feature = "mclegends")]
        &nxgame_mclegends::MCLEGENDS,
        #[cfg(feature = "volcanoprincess")]
        &nxgame_volcanoprincess::VOLCANOPRINCESS,
        #[cfg(feature = "oceanhorn")]
        &nxgame_oceanhorn::OCEANHORN,
        #[cfg(feature = "guacamelee2")]
        &nxgame_guacamelee2::GUACAMELEE2,
        #[cfg(feature = "spelunky2")]
        &nxgame_spelunky2::SPELUNKY2,
        #[cfg(feature = "ac3r")]
        &nxgame_ac3r::AC3R,
        #[cfg(feature = "dr1")]
        &nxgame_dr1::DR1,
        #[cfg(feature = "boomerangfu")]
        &nxgame_boomerangfu::BOOMERANGFU,
        #[cfg(feature = "tickettoride")]
        &nxgame_tickettoride::TICKETTORIDE,
        #[cfg(feature = "dr2")]
        &nxgame_dr2::DR2,
        #[cfg(feature = "ykw4")]
        &nxgame_ykw4::YKW4,
        #[cfg(feature = "vampsurv")]
        &nxgame_vampsurv::VAMPSURV,
        #[cfg(feature = "bluey")]
        &nxgame_bluey::BLUEY,
        #[cfg(feature = "trailsreverie")]
        &nxgame_trailsreverie::TRAILSREVERIE,
        #[cfg(feature = "doom12")]
        &nxgame_doom12::DOOM12,
        #[cfg(feature = "wolf2")]
        &nxgame_wolf2::WOLF2,
        #[cfg(feature = "needy")]
        &nxgame_needy::NEEDY,
        #[cfg(feature = "nitw")]
        &nxgame_nitw::NITW,
        #[cfg(feature = "ittakestwo")]
        &nxgame_ittakestwo::ITTAKESTWO,
        #[cfg(feature = "cbub")]
        &nxgame_cbub::CBUB,
        #[cfg(feature = "ryza3")]
        &nxgame_ryza3::RYZA3,
        #[cfg(feature = "tsubasa2")]
        &nxgame_tsubasa2::TSUBASA2,
        #[cfg(feature = "aokana")]
        &nxgame_aokana::AOKANA,
        #[cfg(feature = "ryza2")]
        &nxgame_ryza2::RYZA2,
        #[cfg(feature = "overcookedse")]
        &nxgame_overcookedse::OVERCOOKEDSE,
        #[cfg(feature = "spongebobtott")]
        &nxgame_spongebobtott::SPONGEBOBTOTT,
        #[cfg(feature = "mv1")]
        &nxgame_mv1::MV1,
        #[cfg(feature = "dbfz")]
        &nxgame_dbfz::DBFZ,
        #[cfg(feature = "bioshock")]
        &nxgame_bioshock::BIOSHOCK,
        #[cfg(feature = "wargroove2")]
        &nxgame_wargroove2::WARGROOVE2,
        #[cfg(feature = "kny2")]
        &nxgame_kny2::KNY2,
        #[cfg(feature = "shantaerr")]
        &nxgame_shantaerr::SHANTAERR,
        #[cfg(feature = "shantaehgh")]
        &nxgame_shantaehgh::SHANTAEHGH,
        #[cfg(feature = "frostpunk")]
        &nxgame_frostpunk::FROSTPUNK,
        #[cfg(feature = "genesisnso")]
        &nxgame_genesisnso::GENESISNSO,
        #[cfg(feature = "skdig")]
        &nxgame_skdig::SKDIG,
        #[cfg(feature = "gk")]
        &nxgame_gk::GK,
        #[cfg(feature = "sbr2")]
        &nxgame_sbr2::SBR2,
        #[cfg(feature = "iconoclasts")]
        &nxgame_iconoclasts::ICONOCLASTS,
        #[cfg(feature = "opusmagnum")]
        &nxgame_opusmagnum::OPUSMAGNUM,
        #[cfg(feature = "nnk2")]
        &nxgame_nnk2::NNK2,
        #[cfg(feature = "twewy")]
        &nxgame_twewy::TWEWY,
        #[cfg(feature = "splatoon3")]
        &nxgame_splatoon3::SPLATOON3,
        #[cfg(feature = "vocmaiden")]
        &nxgame_vocmaiden::VOCMAIDEN,
        #[cfg(feature = "gta3")]
        &nxgame_gta3::GTA3,
        #[cfg(feature = "gbnc")]
        &nxgame_gbnc::GBNC,
        #[cfg(feature = "torna")]
        &nxgame_torna::TORNA,
        #[cfg(feature = "pwaat")]
        &nxgame_pwaat::PWAAT,
        #[cfg(feature = "avatarfg")]
        &nxgame_avatarfg::AVATARFG,
        #[cfg(feature = "nba2k26")]
        &nxgame_nba2k26::NBA2K26,
        #[cfg(feature = "enderlilies")]
        &nxgame_enderlilies::ENDERLILIES,
        #[cfg(feature = "rotk14puk")]
        &nxgame_rotk14puk::ROTK14PUK,
        #[cfg(feature = "bayoorigins")]
        &nxgame_bayoorigins::BAYOORIGINS,
        #[cfg(feature = "rs3")]
        &nxgame_rs3::RS3,
        #[cfg(feature = "loveall2")]
        &nxgame_loveall2::LOVEALL2,
        #[cfg(feature = "narutoconn")]
        &nxgame_narutoconn::NARUTOCONN,
        #[cfg(feature = "nss")]
        &nxgame_nss::NSS,
        #[cfg(feature = "bioshockinf")]
        &nxgame_bioshockinf::BIOSHOCKINF,
        #[cfg(feature = "nesnc")]
        &nxgame_nesnc::NESNC,
        #[cfg(feature = "sosgb")]
        &nxgame_sosgb::SOSGB,
        #[cfg(feature = "cas2")]
        &nxgame_cas2::CAS2,
        #[cfg(feature = "p3p")]
        &nxgame_p3p::P3P,
        #[cfg(feature = "tetriseffect")]
        &nxgame_tetriseffect::TETRISEFFECT,
        #[cfg(feature = "drs")]
        &nxgame_drs::DRS,
        #[cfg(feature = "rf3s")]
        &nxgame_rf3s::RF3S,
        #[cfg(feature = "wingspan")]
        &nxgame_wingspan::WINGSPAN,
        #[cfg(feature = "tacticsogre")]
        &nxgame_tacticsogre::TACTICSOGRE,
        #[cfg(feature = "ac7")]
        &nxgame_ac7::AC7,
        #[cfg(feature = "witcher3wh")]
        &nxgame_witcher3wh::WITCHER3WH,
        #[cfg(feature = "ruina")]
        &nxgame_ruina::RUINA,
        #[cfg(feature = "batmanaa")]
        &nxgame_batmanaa::BATMANAA,
        #[cfg(feature = "thronebreaker")]
        &nxgame_thronebreaker::THRONEBREAKER,
        #[cfg(feature = "codedelaroute")]
        &nxgame_codedelaroute::CODEDELAROUTE,
        #[cfg(feature = "mv3")]
        &nxgame_mv3::MV3,
        #[cfg(feature = "sosfomt")]
        &nxgame_sosfomt::SOSFOMT,
        #[cfg(feature = "blueyquest")]
        &nxgame_blueyquest::BLUEYQUEST,
        #[cfg(feature = "uw4")]
        &nxgame_uw4::UW4,
        #[cfg(feature = "mk11")]
        &nxgame_mk11::MK11,
        #[cfg(feature = "grime")]
        &nxgame_grime::GRIME,
        #[cfg(feature = "megadrivec")]
        &nxgame_megadrivec::MEGADRIVEC,
        #[cfg(feature = "hogwarts")]
        &nxgame_hogwarts::HOGWARTS,
        #[cfg(feature = "espradepsi")]
        &nxgame_espradepsi::ESPRADEPSI,
        #[cfg(feature = "paranormasight2")]
        &nxgame_paranormasight2::PARANORMASIGHT2,
        #[cfg(feature = "tetrisforever")]
        &nxgame_tetrisforever::TETRISFOREVER,
        #[cfg(feature = "tmntsr")]
        &nxgame_tmntsr::TMNTSR,
        #[cfg(feature = "xcx2")]
        &nxgame_xcx2::XCX2,
        #[cfg(feature = "kirbyfl2")]
        &nxgame_kirbyfl2::KIRBYFL2,
        #[cfg(feature = "cyberpunk")]
        &nxgame_cyberpunk::CYBERPUNK,
        #[cfg(feature = "xc2ns2")]
        &nxgame_xc2ns2::XC2NS2,
        #[cfg(feature = "xcde2")]
        &nxgame_xcde2::XCDE2,
    ]
}
