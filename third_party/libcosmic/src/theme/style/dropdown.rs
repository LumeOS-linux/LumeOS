// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: MPL-2.0

use crate::Theme;
use crate::widget::dropdown;
use iced::{Background, Color};

impl dropdown::menu::StyleSheet for Theme {
    type Style = ();

    fn appearance(&self, _style: &Self::Style) -> dropdown::menu::Appearance {
        let cosmic = self.cosmic();

        // lume: GNOME's popover list: the card color, a hairline edge, a
        // neutral highlight; the current item only carries the check mark.
        let on: Color = cosmic.on_bg_color().into();
        dropdown::menu::Appearance {
            text_color: on,
            background: Background::Color(cosmic.primary(self.transparent).base.into()),
            border_width: 1.0,
            border_radius: cosmic.corner_radii.radius_m.into(),
            border_color: Color { a: 0.08, ..on },

            hovered_text_color: on,
            hovered_background: Background::Color(Color { a: 0.08, ..on }),

            selected_text_color: on,
            selected_background: Background::Color(Color::TRANSPARENT),

            description_color: cosmic
                .primary(self.transparent)
                .component
                .on_disabled
                .into(),
        }
    }
}
