#!/usr/bin/env python3
"""Writes NBCode.xcodeproj: the app for iPad and iPhone, its share extension and the tests that tap through it. Run it
after adding a file or changing the version."""

from __future__ import annotations

import hashlib
import json
import plistlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent
PROJ_DIR = ROOT / "NBCode.xcodeproj"
SCHEME_DIR = PROJ_DIR / "xcshareddata" / "xcschemes"
# The app has the version of the NB Code it is released with: 0.16.6 is build 1606.
VERSION = json.loads((ROOT / "../web/package.json").read_text())["version"]
MAJOR, MINOR, PATCH = map(int, VERSION.split("."))
BUILD = MAJOR * 10000 + MINOR * 100 + PATCH
APP_ID = "com.norfbay.nbcode.ios"
# What the app loads at run time beside its own code. `page.js` and the demo are the same in the Android app.
RESOURCES = {
    "NBCode/Assets.xcassets": "folder.assetcatalog",
    "NBCode/PrivacyInfo.xcprivacy": "text.plist.xml",
    "../mobile/page.js": "sourcecode.javascript",
}
PACK_DEMO = '"$SRCROOT/../mobile/demo/pack.sh" "$TARGET_BUILD_DIR/$UNLOCALIZED_RESOURCES_FOLDER_PATH/demo"\n'

objects: dict[str, dict] = {}


def uid(name: str) -> str:
    return hashlib.sha256(f"nbcode-ios-v1:{name}".encode("utf-8")).hexdigest()[:24].upper()


def add(seed: str, isa: str, /, **fields) -> str:
    key = uid(seed)
    objects[key] = {"isa": isa, **fields}
    return key


def file_ref(path: str, kind: str) -> str:
    return add(f"Ref:{path}", "PBXFileReference", lastKnownFileType=kind, name=Path(path).name, path=path, sourceTree="SOURCE_ROOT")


def phase(name: str, isa: str, refs: list[str], **fields) -> str:
    files = [add(f"Build:{name}:{ref}", "PBXBuildFile", fileRef=ref) for ref in refs]
    return add(f"Phase:{name}", isa, buildActionMask=2147483647, files=files, runOnlyForDeploymentPostprocessing=0, **fields)


def configurations(name: str, shared: dict, debug: dict, release: dict) -> str:
    made = [
        add(f"Cfg:{name}:{kind}", "XCBuildConfiguration", name=kind, buildSettings={**shared, **own})
        for kind, own in (("Debug", debug), ("Release", release))
    ]
    return add(f"CfgList:{name}", "XCConfigurationList", buildConfigurations=made, defaultConfigurationIsVisible=0, defaultConfigurationName="Release")


def target_settings(plist: str, entitlements: str, bundle_id: str, extra: dict) -> dict:
    return {
        "CODE_SIGN_ENTITLEMENTS": entitlements,
        "CODE_SIGN_STYLE": "Automatic",
        "CURRENT_PROJECT_VERSION": str(BUILD),
        "DEVELOPMENT_TEAM": "D683KUBD34",
        "GENERATE_INFOPLIST_FILE": "NO",
        "INFOPLIST_FILE": plist,
        "IPHONEOS_DEPLOYMENT_TARGET": "17.0",
        "MARKETING_VERSION": VERSION,
        "PRODUCT_BUNDLE_IDENTIFIER": bundle_id,
        "PRODUCT_NAME": "$(TARGET_NAME)",
        "SDKROOT": "iphoneos",
        "SUPPORTED_PLATFORMS": "iphoneos iphonesimulator",
        "SUPPORTS_MACCATALYST": "NO",
        "SWIFT_EMIT_LOC_STRINGS": "YES",
        "SWIFT_VERSION": "5.0",
        "TARGETED_DEVICE_FAMILY": "1,2",
        **extra,
    }


def build_project() -> None:
    app_swift = sorted(f"NBCode/{path.name}" for path in (ROOT / "NBCode").glob("*.swift"))
    share_swift = sorted(f"ShareExtension/{path.name}" for path in (ROOT / "ShareExtension").glob("*.swift"))
    both_swift = sorted(f"Shared/{path.name}" for path in (ROOT / "Shared").glob("*.swift"))

    test_swift = sorted(f"tests/ui/{path.name}" for path in (ROOT / "tests/ui").glob("*.swift"))

    sources = {path: file_ref(path, "sourcecode.swift") for path in app_swift + share_swift + both_swift + test_swift}
    resources = [file_ref(path, kind) for path, kind in RESOURCES.items()]
    others = [file_ref(path, "text.plist.xml") for path in ("NBCode/Info.plist", "NBCode/NBCode.entitlements", "ShareExtension/Info.plist", "ShareExtension/ShareExtension.entitlements")]
    app_product = add("Product:NBCode.app", "PBXFileReference", explicitFileType="wrapper.application", includeInIndex=0, path="NBCode.app", sourceTree="BUILT_PRODUCTS_DIR")
    share_product = add("Product:ShareExtension.appex", "PBXFileReference", explicitFileType="wrapper.app-extension", includeInIndex=0, path="ShareExtension.appex", sourceTree="BUILT_PRODUCTS_DIR")

    test_product = add("Product:NBCodeUITests.xctest", "PBXFileReference", explicitFileType="wrapper.cfbundle", includeInIndex=0, path="NBCodeUITests.xctest", sourceTree="BUILT_PRODUCTS_DIR")
    products = add("ProductsGroup", "PBXGroup", children=[app_product, share_product, test_product], name="Products", sourceTree="<group>")
    main_group = add("MainGroup", "PBXGroup", children=[*sources.values(), *resources, *others, products], sourceTree="<group>")
    project_id = uid("PBXProject")

    share_target = add(
        "Target:ShareExtension", "PBXNativeTarget", name="ShareExtension", productName="ShareExtension", productReference=share_product,
        productType="com.apple.product-type.app-extension", buildRules=[], dependencies=[],
        buildPhases=[phase("ShareSources", "PBXSourcesBuildPhase", [sources[path] for path in share_swift + both_swift])],
        buildConfigurationList=configurations(
            "ShareTarget",
            target_settings("ShareExtension/Info.plist", "ShareExtension/ShareExtension.entitlements", f"{APP_ID}.share", {
                "APPLICATION_EXTENSION_API_ONLY": "YES",
                "LD_RUNPATH_SEARCH_PATHS": "$(inherited) @executable_path/Frameworks @executable_path/../../Frameworks",
                "SKIP_INSTALL": "YES",
            }),
            {}, {},
        ),
    )
    proxy = add("Proxy:ShareExtension", "PBXContainerItemProxy", containerPortal=project_id, proxyType=1, remoteGlobalIDString=share_target, remoteInfo="ShareExtension")
    dependency = add("Dependency:ShareExtension", "PBXTargetDependency", target=share_target, targetProxy=proxy)
    embed = add("Build:Embed", "PBXBuildFile", fileRef=share_product, settings={"ATTRIBUTES": ["RemoveHeadersOnCopy"]})

    app_target = add(
        "Target:NBCode", "PBXNativeTarget", name="NBCode", productName="NBCode", productReference=app_product,
        productType="com.apple.product-type.application", buildRules=[], dependencies=[dependency],
        buildPhases=[
            phase("Sources", "PBXSourcesBuildPhase", [sources[path] for path in app_swift + both_swift]),
            phase("Resources", "PBXResourcesBuildPhase", resources),
            add("Phase:Demo", "PBXShellScriptBuildPhase", buildActionMask=2147483647, files=[], inputPaths=[], outputPaths=[], name="Pack the demo",
                runOnlyForDeploymentPostprocessing=0, alwaysOutOfDate=1, shellPath="/bin/sh", shellScript=PACK_DEMO),
            add("Phase:Embed", "PBXCopyFilesBuildPhase", buildActionMask=2147483647, dstPath="", dstSubfolderSpec=13, files=[embed],
                name="Embed Foundation Extensions", runOnlyForDeploymentPostprocessing=0),
        ],
        buildConfigurationList=configurations(
            "Target",
            target_settings("NBCode/Info.plist", "NBCode/NBCode.entitlements", APP_ID, {
                "ASSETCATALOG_COMPILER_APPICON_NAME": "AppIcon",
                "ENABLE_PREVIEWS": "YES",
                "ENABLE_USER_SCRIPT_SANDBOXING": "NO",
                "LD_RUNPATH_SEARCH_PATHS": "$(inherited) @executable_path/Frameworks",
            }),
            {}, {},
        ),
    )

    app_proxy = add("Proxy:NBCode", "PBXContainerItemProxy", containerPortal=project_id, proxyType=1, remoteGlobalIDString=app_target, remoteInfo="NBCode")
    test_target = add(
        "Target:NBCodeUITests", "PBXNativeTarget", name="NBCodeUITests", productName="NBCodeUITests", productReference=test_product,
        productType="com.apple.product-type.bundle.ui-testing", buildRules=[],
        dependencies=[add("Dependency:NBCode", "PBXTargetDependency", target=app_target, targetProxy=app_proxy)],
        buildPhases=[phase("TestSources", "PBXSourcesBuildPhase", [sources[path] for path in test_swift])],
        buildConfigurationList=configurations(
            "TestTarget",
            {"CODE_SIGN_STYLE": "Automatic", "DEVELOPMENT_TEAM": "D683KUBD34", "GENERATE_INFOPLIST_FILE": "YES",
             "IPHONEOS_DEPLOYMENT_TARGET": "17.0", "PRODUCT_BUNDLE_IDENTIFIER": f"{APP_ID}.uitests", "PRODUCT_NAME": "$(TARGET_NAME)",
             "SDKROOT": "iphoneos", "SWIFT_VERSION": "5.0", "TARGETED_DEVICE_FAMILY": "1,2", "TEST_TARGET_NAME": "NBCode"},
            {}, {},
        ),
    )

    project_settings = {
        "ALWAYS_SEARCH_USER_PATHS": "NO",
        "CLANG_ENABLE_MODULES": "YES",
        "CLANG_ENABLE_OBJC_ARC": "YES",
        "COPY_PHASE_STRIP": "NO",
        "ENABLE_STRICT_OBJC_MSGSEND": "YES",
        "IPHONEOS_DEPLOYMENT_TARGET": "17.0",
        "SDKROOT": "iphoneos",
    }
    project_list = configurations(
        "Project", project_settings,
        {"DEBUG_INFORMATION_FORMAT": "dwarf", "ENABLE_TESTABILITY": "YES", "GCC_OPTIMIZATION_LEVEL": "0", "ONLY_ACTIVE_ARCH": "YES",
         "SWIFT_ACTIVE_COMPILATION_CONDITIONS": "DEBUG $(inherited)", "SWIFT_OPTIMIZATION_LEVEL": "-Onone"},
        {"DEBUG_INFORMATION_FORMAT": "dwarf-with-dsym", "ENABLE_NS_ASSERTIONS": "NO", "SWIFT_COMPILATION_MODE": "wholemodule", "VALIDATE_PRODUCT": "YES"},
    )
    objects[project_id] = {
        "isa": "PBXProject",
        "attributes": {"BuildIndependentTargetsInParallel": "1", "LastSwiftUpdateCheck": "1600", "LastUpgradeCheck": "1600"},
        "buildConfigurationList": project_list,
        "compatibilityVersion": "Xcode 14.0",
        "developmentRegion": "en",
        "hasScannedForEncodings": 0,
        "knownRegions": ["en", "Base"],
        "mainGroup": main_group,
        "productRefGroup": products,
        "projectDirPath": "",
        "projectRoot": "",
        "targets": [app_target, share_target, test_target],
    }
    project = {"archiveVersion": "1", "classes": {}, "objectVersion": "56", "objects": objects, "rootObject": project_id}
    (PROJ_DIR / "project.pbxproj").write_bytes(plistlib.dumps(project))


def build_scheme() -> str:
    target = f"""<BuildableReference
               BuildableIdentifier = "primary"
               BlueprintIdentifier = "{uid("Target:NBCode")}"
               BuildableName = "NBCode.app"
               BlueprintName = "NBCode"
               ReferencedContainer = "container:NBCode.xcodeproj">
            </BuildableReference>"""
    return f"""<?xml version="1.0" encoding="UTF-8"?>
<Scheme
   LastUpgradeVersion = "1600"
   version = "1.7">
   <BuildAction
      parallelizeBuildables = "YES"
      buildImplicitDependencies = "YES">
      <BuildActionEntries>
         <BuildActionEntry
            buildForTesting = "YES"
            buildForRunning = "YES"
            buildForProfiling = "YES"
            buildForArchiving = "YES"
            buildForAnalyzing = "YES">
            {target}
         </BuildActionEntry>
      </BuildActionEntries>
   </BuildAction>
   <TestAction
      buildConfiguration = "Debug"
      selectedDebuggerIdentifier = "Xcode.DebuggerFoundation.Debugger.LLDB"
      selectedLauncherIdentifier = "Xcode.DebuggerFoundation.Launcher.LLDB"
      shouldUseLaunchSchemeArgsEnv = "YES">
      <Testables>
         <TestableReference
            skipped = "NO">
            <BuildableReference
               BuildableIdentifier = "primary"
               BlueprintIdentifier = "{uid("Target:NBCodeUITests")}"
               BuildableName = "NBCodeUITests.xctest"
               BlueprintName = "NBCodeUITests"
               ReferencedContainer = "container:NBCode.xcodeproj">
            </BuildableReference>
         </TestableReference>
      </Testables>
   </TestAction>
   <LaunchAction
      buildConfiguration = "Debug"
      selectedDebuggerIdentifier = "Xcode.DebuggerFoundation.Debugger.LLDB"
      selectedLauncherIdentifier = "Xcode.DebuggerFoundation.Launcher.LLDB"
      launchStyle = "0"
      useCustomWorkingDirectory = "NO"
      ignoresPersistentStateOnLaunch = "NO"
      debugDocumentVersioning = "YES"
      debugServiceExtension = "internal"
      allowLocationSimulation = "YES">
      <BuildableProductRunnable
         runnableDebuggingMode = "0">
         {target}
      </BuildableProductRunnable>
   </LaunchAction>
   <ArchiveAction
      buildConfiguration = "Release"
      revealArchiveInOrganizer = "YES">
   </ArchiveAction>
</Scheme>
"""


def main() -> None:
    SCHEME_DIR.mkdir(parents=True, exist_ok=True)
    build_project()
    (SCHEME_DIR / "NBCode.xcscheme").write_text(build_scheme(), encoding="utf-8")
    print(f"Generated {PROJ_DIR}")


if __name__ == "__main__":
    main()
