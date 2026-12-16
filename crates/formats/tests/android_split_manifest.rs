//! Split APK declarations in a binary AndroidManifest.xml: what a base APK from an app bundle needs
//! installed beside it, and which split a split APK is.

use craft_anything_formats::axml::{manifest, parse};
use craft_anything_testkit::android::{AxAttr, AxNode, AxVal, a, axml};

fn plain<'a>(name: &'a str, val: &'a str) -> AxAttr<'a> {
    AxAttr { name, res_id: None, val: AxVal::Str(val) }
}

/// A base APK as a store delivers it: required split types on `<manifest>`, `isSplitRequired` on
/// `<application>` and the store's meta-data marker.
#[test]
fn a_base_apk_declares_the_splits_it_needs() {
    let bytes = axml(&[
        AxNode::Start("manifest", vec![plain("package", "com.example.vpn"), a("requiredSplitTypes", 0x0101_064e, AxVal::Str("base__abi, base__density"))]),
        AxNode::Start("application", vec![a("isSplitRequired", 0x0101_0591, AxVal::Bool(true))]),
        AxNode::Start("meta-data", vec![a("name", 0x0101_0003, AxVal::Str("com.android.vending.splits.required")), a("value", 0x0101_0024, AxVal::Bool(true))]),
        AxNode::End("meta-data"),
        AxNode::End("application"),
        AxNode::End("manifest"),
    ]);
    let m = manifest(&parse(&bytes).unwrap());
    assert_eq!(m.package.as_deref(), Some("com.example.vpn"));
    assert_eq!(m.splits.required_split_types, ["base__abi", "base__density"]);
    assert_eq!(m.splits.is_split_required, Some(true));
    assert_eq!(m.splits.splits_required_meta_data, Some(true));
    assert!(m.splits.split.is_none());
    assert!(m.splits.requires_splits());
}

/// A configuration split names itself and the split type it provides; it needs nothing more.
#[test]
fn a_split_apk_names_itself() {
    let bytes = axml(&[
        AxNode::Start(
            "manifest",
            vec![
                plain("package", "com.example.vpn"),
                plain("split", "config.arm64_v8a"),
                a("isFeatureSplit", 0x0101_055b, AxVal::Bool(false)),
                a("splitTypes", 0x0101_064f, AxVal::Str("base__abi")),
            ],
        ),
        AxNode::Start("application", vec![]),
        AxNode::End("application"),
        AxNode::End("manifest"),
    ]);
    let m = manifest(&parse(&bytes).unwrap());
    assert_eq!(m.splits.split.as_deref(), Some("config.arm64_v8a"));
    assert_eq!(m.splits.is_feature_split, Some(false));
    assert_eq!(m.splits.split_types, ["base__abi"]);
    assert!(!m.splits.requires_splits());
}

/// An ordinary single APK declares no splits, and other meta-data doesn't look like the store's marker.
#[test]
fn a_whole_apk_needs_no_splits() {
    let bytes = axml(&[
        AxNode::Start("manifest", vec![plain("package", "com.example.whole")]),
        AxNode::Start("application", vec![]),
        AxNode::Start("meta-data", vec![a("name", 0x0101_0003, AxVal::Str("com.example.flag")), a("value", 0x0101_0024, AxVal::Bool(true))]),
        AxNode::End("meta-data"),
        AxNode::End("application"),
        AxNode::End("manifest"),
    ]);
    let m = manifest(&parse(&bytes).unwrap());
    assert_eq!(m.splits, Default::default());
    assert!(!m.splits.requires_splits());
}
