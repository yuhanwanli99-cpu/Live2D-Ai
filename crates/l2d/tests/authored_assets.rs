use std::{collections::BTreeMap, fs, path::PathBuf, sync::Arc};

use l2d::{
    asset::{
        ModelPackage,
        authored::{Expression, Motion},
    },
    model::LoadedModel,
    pose_stack::{Clip, ClipFrame},
    renderer::{FIXED_DT_60HZ, OffscreenRenderer},
};

const EXPRESSION: &[u8] = br#"{"FadeInTime":1,"FadeOutTime":0.5,"Parameters":[
    {"Id":"Add","Value":0.4,"Blend":"Add"},
    {"Id":"Multiply","Value":2,"Blend":"Multiply"},
    {"Id":"Overwrite","Value":0.8,"Blend":"Overwrite"}]}"#;

const MOTION: &[u8] =
    br#"{"Version":3,"Meta":{"Duration":4,"Loop":true,"FadeInTime":1,"FadeOutTime":1},
    "Curves":[{"Target":"Parameter","Id":"Curve","FadeInTime":0.5,
    "Segments":[0,0, 0,1,2, 1,1,2,2,4,2,4, 2,3,6, 3,4,8]}]}"#;

#[test]
fn authored_expression_blends_from_the_frame_base_at_half_weight() {
    let expression = Expression::parse(EXPRESSION).unwrap();
    for (parameter, expected) in expression.parameters.iter().zip([0.6, 0.6, 0.6]) {
        assert!((parameter.mix(0.4, 0.5) - expected).abs() < 1e-6);
        assert_eq!(parameter.mix(0.4, 0.0), 0.4);
    }
}

#[test]
fn authored_motion_samples_segments_loop_and_fade_overrides() {
    let motion = Motion::parse(MOTION, Some(2.0), Some(3.0)).unwrap();
    let curve = &motion.curves[0];
    assert_eq!(motion.fade_in_time, 2.0);
    assert_eq!(motion.fade_out_time, 3.0);
    for (time, value) in [
        (0.5, 1.0),
        (1.5, 3.0),
        (2.5, 4.0),
        (3.0, 8.0),
        (3.5, 8.0),
        (4.0, 8.0),
    ] {
        assert!((curve.sample(time) - value).abs() < 1e-5);
    }
    assert_eq!(motion.time(4.5), 0.5);
    assert!((motion.weight(curve, 0.25, 1.5) - 0.25).abs() < 1e-6);
}

#[test]
fn authored_catalog_preserves_order_and_loads_from_memory_and_staged_disk() {
    let manifest = br#"{"Version":3,"FileReferences":{"Moc":"dummy.moc3",
        "Expressions":[{"Name":"Smile","File":"smile.exp3.json"},{"Name":"Bad","File":"missing.exp3.json"}],
        "Motions":{"Wave":[{"File":"missing.motion3.json"},{"File":"motion/valid.motion3.json","FadeOutTime":0.25}]}}}"#;
    let resources = BTreeMap::from([
        ("dummy.moc3".to_string(), b"MOC3".to_vec()),
        ("smile.exp3.json".to_string(), EXPRESSION.to_vec()),
        ("motion/valid.motion3.json".to_string(), MOTION.to_vec()),
    ]);
    let temp = std::env::temp_dir().join(format!("p3-authored-{}", std::process::id()));
    let source = temp.join("source");
    let staged = temp.join("staged").join("model.model3.json");
    fs::create_dir_all(source.join("motion")).unwrap();
    let src_manifest = source.join("test.model3.json");
    fs::write(&src_manifest, manifest).unwrap();
    for (file, bytes) in &resources {
        fs::write(source.join(file), bytes).unwrap();
    }
    ModelPackage::stage_import(&src_manifest, &staged).unwrap();
    for package in [
        ModelPackage::from_memory_map(manifest, &resources).unwrap(),
        ModelPackage::load(&staged).unwrap(),
    ] {
        let catalog = package.authored();
        assert!(catalog.expressions[0].clip.is_some());
        assert!(catalog.expressions[1].clip.is_none());
        let wave = &catalog.motions["Wave"];
        assert!(wave[0].is_none());
        assert_eq!(wave[1].as_ref().unwrap().clip.fade_out_time, 0.25);
    }
    fs::remove_dir_all(temp).unwrap();
}

#[test]
fn epsilon_author_resources_change_rendered_pixels_and_reset_on_model_swap() {
    let Some(manifest) = std::env::var_os("L2D_AUTHORED_MODEL3").map(PathBuf::from) else {
        println!("SKIP: 未提供 L2D_AUTHORED_MODEL3");
        return;
    };
    let package = ModelPackage::load(&manifest).unwrap();
    let smile = Arc::clone(
        package
            .authored()
            .expressions
            .iter()
            .find(|entry| entry.name == "Smile")
            .unwrap()
            .clip
            .as_ref()
            .unwrap(),
    );
    // Idle 是清单中明确标注的动作。导演不会把它绑定成 Wave。
    let motion = Arc::clone(&package.authored().motions["Idle"][0].as_ref().unwrap().clip);
    let loaded = LoadedModel::resolve(package).unwrap();
    let mut renderer = OffscreenRenderer::new(256, 256).unwrap();
    renderer.load_model(&loaded).unwrap();
    renderer.core().set_idle_enabled(false);
    let before = renderer.render_frame().unwrap();
    let frame = |serial, clip, elapsed| ClipFrame {
        serial,
        clip,
        elapsed,
        remaining: 3.0,
        strength: 1.0,
    };
    renderer
        .core()
        .set_authored_frames(vec![frame(1, Clip::Expression(smile.clone()), 1.5)]);
    renderer.update(FIXED_DT_60HZ).unwrap();
    let expression = renderer.render_frame().unwrap();
    assert_ne!(before.pixels, expression.pixels);
    renderer.core().set_authored_frames(vec![
        frame(1, Clip::Expression(smile), 1.5),
        frame(2, Clip::Motion(motion), 1.6),
    ]);
    renderer.update(FIXED_DT_60HZ).unwrap();
    assert_ne!(expression.pixels, renderer.render_frame().unwrap().pixels);
    let bai = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/models/bai/runtime/bai.model3.json");
    let bai = LoadedModel::resolve(ModelPackage::load(&bai).unwrap()).unwrap();
    let mut fresh = renderer.core().load_fresh(&bai).unwrap();
    assert!(fresh.authored_catalog().expressions.is_empty());
    let eye = fresh.stack().get_parameter("ParamEyeLOpen");
    assert_eq!(eye, Some(1.0));
}
