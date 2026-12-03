# Build an unsigned iPhoneOS IPA

The IPA contains one NVN game for arm64 iPhones and iPads running iOS or iPadOS 26 or later. A hardware keyboard or game controller supplies gameplay input. Guest software-keyboard prompts return a cancellation.

On a Mac, select Xcode with the iPhoneOS 26 SDK or later and the Metal toolchain. Install the Rust device target.

```sh
rustup target add aarch64-apple-ios
```

From the repository root, prepare a complete Mac shader build with retained Metal shader source. Use the usual `nxb build` inputs for your game. Add `--auto-analyze` for a game without a title module.

```sh
NXB_KEEP_MSL=1 nxb build "<game folder>" -k "<prod.keys>" --platform mac -o "$PWD/Game.app"
sh tools/ios/build-ipa.sh "$PWD/Game.app" "$PWD/Game.ipa"
```

Choose a new IPA path outside the input app. The script links the rewritten modules into a device framework, compiles the device Metal libraries, and builds the UIKit host. It checks the staged files against the SHA-256 receipt for that build, verifies the ZIP, and prints the unsigned IPA’s SHA-256.

To check staging and input validation with synthetic files, run `sh tools/ios/test-package.sh`. The same fixture runs in `tools/check.sh test`.
