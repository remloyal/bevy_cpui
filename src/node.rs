use bevy::prelude::*;

/// Marks the full-height CPUI panel UI node.
#[derive(Component)]
pub struct CpuiPanel;

pub(crate) fn panel_bundle(image: Handle<Image>, width: f32) -> impl Bundle {
    (
        CpuiPanel,
        Node {
            position_type: PositionType::Absolute,
            left: px(0.0),
            top: px(0.0),
            width: px(width),
            height: percent(100.0),
            ..default()
        },
        ImageNode::new(image),
        // The panel covers its rect, so picking should not fall through to
        // the 3D scene or to UI nodes underneath.
        Pickable::default(),
        GlobalZIndex(100),
    )
}
