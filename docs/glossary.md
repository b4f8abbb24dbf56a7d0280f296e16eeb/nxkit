# Glossary

This glossary gives one term for each concept. All documents in this folder use these terms and no synonyms.
The documents use Simplified Technical English (ASD-STE100). The terms below are technical nouns or technical verbs.

## Technical nouns

| term | definition |
|---|---|
| ANE, Neural Engine | The Apple block for neural networks. `nxkit-coreml` runs a Core ML model on it. NDVE can use it (`NXKIT_NDVE_ANE`). |
| build world, runtime world | The two groups of crates with their own layers. The build world (`nxb-*`, the front end, the titles) makes the app and has the layers L0 to L3, F, T and dev. The runtime world (`nxkit-*`) runs the game and has the layers R0 to R4 (W25). |
| composition root | The one place that builds the parts of a program and connects them. For the runtime it is `nxkit-host` (W26). |
| cycle group | A set of top-level modules of one crate that reach each other through their references (a strongly connected component). `xtask modules` lets the groups only shrink (W24). |
| process-wide static | A `static` that holds state for the whole process (`OnceLock`, `Mutex`, an atomic). A runtime crate keeps one only at the guest boundary, for a handler with no context or for a diagnostic counter. `xtask statics` counts them (W26). |
| settings snapshot | `nxkit_abi::env::Env`: the `NXKIT_*` variables, read once at the start of the host. It is the one source of the runtime's settings from the environment (W27). Each crate parses it into its typed settings in its `settings.rs`. |
| settings slot | `nxkit_abi::env::Slot`: the place of a crate's typed settings for code with no context. The host fills it once at start. A second fill, or a read before the fill, is an error. |
| base pipeline | The unspecialized render pipeline that the archive holds for one shader pair, with no colour state. A pipeline of a draw is made from it by specialization. |
| block shadow | A plain colour texture that a render pass writes when the attachment is a compressed texture. After the pass its content is copied into the blocks of the compressed texture. |
| DVFS | Dynamic voltage and frequency scaling: the GPU changes its clock with its load. Thus the GPU time in ms of the same work rises when a paced frame is lighter. Measured on an M2 Max, about 4 ms at the start became 11 to 14 ms at about 750 MHz instead of 1398 MHz (see `pacing.md`). |
| NDSR | The neural super resolution library of the Nintendo SDK, used by the agl family as the in-game upscaler. `nxkit-ndsr` runs its networks (packs `vr`, `vr_light`) with own kernels. |
| NDVE | The movie upscaler of the Nintendo SDK (`nn::ndve`): a U-Net and a resampler on the picture of a movie. `nxkit-ndve` runs it with own kernels or on the Neural Engine. |
| prewarm | The work at the start of the host that makes the pipelines of the runtime list before the first frame. |
| shard | One batch of the pipeline archive as a file of its own under `pipelines/`, found through the index `index.nxpi`. The host keeps at most 32 open. |
| specialization | Making a render pipeline for a colour state (formats, blend, write mask) from an unspecialized base with Metal 4, with no shader compile. |
| vertex pulling | A vertex shader that reads its vertex streams itself from a layout block (`dm_vlayout`, buffer 16) through its `_bp` library, so its pipelines have no vertex layout. |
| cache export | One file with the cache entries of a title, made by `nxb cache export`. It has a checksum at the end. |
| allow list | The list of shader digests with the verdict `own-identical`. When the raw path does not take a shader, the own front end compiles it only if it is on this list. Other shaders go to the Apple front end. |
| Apple front end | Apple's `metal -c` compiler, used from MSL source to AIR. |
| AIR | Apple's intermediate representation for Metal shaders. It is LLVM IR with Apple metadata and intrinsics. |
| back half | The part of the Metal compile after the front end: `air-opt` (or `metal -c` from IR) and `metallib`. |
| build | The full procedure that makes an app from a game package. |
| chain version (V) | A hash of the host's shader chain files, plus the options string `debug=True reduced=True`. It names the folder `b-<V>/`. No Rust source goes into V. The translator key `nxb.xlate.v2` contains V. |
| compile input | One MSL source with one compile convention. The shader step compiles each compile input one time. |
| corpus | A set of compile inputs from one game, kept on the local machine for tests. |
| deny list | The list of shader digests that the own front end must not compile. |
| event code | The stable code (`NXB` and four digits) of an event in the NDJSON stream. Each event also has a severity. |
| early cutoff | A stage does not run when the keys of its inputs did not change. The term comes from build systems. Refer to [early-cutoff.md](early-cutoff.md). |
| fallback | The use of the Apple tool for a shader or a file that the own code does not cover. |
| game package | An input file or folder with game content: NSP, XCI, NSZ, XCZ, NUP. |
| host | The runtime program that loads the game files and the shader libraries on the target Mac. |
| library | A Metal library file (`.metallib`). |
| manifest | The list of files of one store entry, with size and digest of each file. The store writes it last. |
| partial build | A build with `--partial`. It builds only the shaders of the shader manifest and writes `_b_partial.json`. |
| provisional profile | The game profile that `nxb build` writes for a game that has no registered profile. The survey of the game gives its values. It is not checked by a run of the game. |
| nxnative | The MIT project that runs Switch games on the Mac with its own engine (https://github.com/seedds/nxnative). Title modules and rules name the nxnative commit that a value comes from. See [THIRD_PARTY.md](../THIRD_PARTY.md). |
| own front end | The Rust compiler from MSL to AIR in this workspace (layer F). |
| parity test | A test that compares the output of a stage with a stored expected output, byte for byte. |
| PCE | P-core equivalent. PCE = P + e x E, with P and E the core counts and e the relative speed of an E core. |
| raw allow list | The list of shader digests that matched in the GPU differential test. Before 0.4.0, only these shaders used the raw path. Now the list is optional (`NXB_OWN_RAW=list`). |
| raw path | The path of the own front end that writes the bitcode and the library container itself. Its output is not byte-identical to Apple's output. Since 0.4.0, it is on for each Mac shader that the front end accepts. |
| reference machine | An Apple M2 Max with 8 performance cores, 4 efficiency cores and 32 GB of memory. |
| reference title | The one game that gave all measured numbers in these documents. |
| overlap | Two stages of `nxb build` run at the same time. The events stay the same as in a run in series. |
| Rust translator | The translator in the crates `nxb-xlate` and `nxb-maxwell`. It writes MSL directly and runs in the process of the shader step. |
| rewrite rules | The registered patches for code modules (cuts, observation gates, frame step stubs and others), kept as data in the title module (`rules/<title ID>.toml`). |
| reuse key | A digest of all inputs of a stage. If the key does not change, the stage uses its previous output. |
| shader step | The stage that translates and compiles the shaders of a game into libraries. The command is `nxb shaders`. |
| survey | The examination of the files of a game that has no profile. It writes `survey.md` and the values of the provisional profile. Use `--survey-only` to stop after it. |
| stage | One part of the build: extract, rewrite, split, shader step, pipeline archive, pack, sign. |
| Unsupported | The result of a tool for an input that it does not cover. The exit code is 4, and the caller must do the step another way. |
| store | The content-addressed result store (`nxb-store`). |
| verdict | The result of the front-end check for one compile input: `own-identical`, `own-validated` or `apple`. |
| shader manifest | A text file with shader keys, one for each line. `--shader-manifest` builds these shaders first. |
| work folder | The folder with the intermediate files of one build. Its layout is fixed by the stages. |

## Technical verbs

These verbs are computer-process verbs (rule 1.12). The documents use them only with this definition.

| verb | definition |
|---|---|
| compile | Change source code into machine code or IR with a compiler. |
| decrypt | Change encrypted data into plain data. |
| extract | Copy the files out of a game package. |
| hash | Calculate a digest. |
| link | Join compiled modules into one file. |
| parse | Read a file format into a data structure. |
| run | Start a program and let it operate until it stops. |
| sign | Add a code signature to a file. |
| split | Find the shaders in the game files and write them into package records. |
| rewrite | Change the code of a game module so that it runs on the target. Also the name of the stage. |
| translate | Change machine code of the game GPU into MSL. |

## Number labels

Each number has a label: **measured** (from a run on the reference machine, frequently with other programs on the CPU),
**derived** (a calculation from measured numbers) or **estimate** (nobody measured it).
