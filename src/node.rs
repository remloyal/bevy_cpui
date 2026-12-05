use bevy::prelude::{Bundle, Component, Handle, Image, ImageNode, Node, Pickable};
use bevy::ui::{GlobalZIndex, PositionType, percent, px};
use bevy::utils::default;

/// Marks the CPUI UI node.
#[derive(Component)]
pub struct CpuiPanel;

pub(crate) fn panel_bundle(
    image: Handle<Image>,
    panel_width: Option<f32>,
    transparent: bool,
) -> impl Bundle {
    let node = if let Some(width) = panel_width {
        Node {
            position_type: PositionType::Absolute,
            left: px(0.0),
            top: px(0.0),
            width: px(width),
            height: percent(100.0),
            ..default()
        }
    } else {
        Node {
            position_type: PositionType::Absolute,
            left: px(0.0),
            top: px(0.0),
            width: percent(100.0),
            height: percent(100.0),
            ..default()
        }
    };

    (
        CpuiPanel,
        node,
        ImageNode::new(image),
        // A panel owns its rectangle. An overlay starts as IGNORE; the input
        // system switches it to `Pickable::default()` only while the cursor is
        // over painted CPUI pixels.
        if transparent {
            Pickable::IGNORE
        } else {
            Pickable::default()
        },
        GlobalZIndex(100),
    )
}
