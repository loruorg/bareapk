package com.bareapk;

import java.util.List;

/** A view on the screen. Text fields are null when the view has no such text. */
public record View(
        String className,
        String id,
        String text,
        String hint,
        String description,
        Bounds bounds,
        boolean clickable,
        boolean focusable,
        boolean focused,
        boolean enabled,
        boolean checkable,
        boolean checked,
        boolean selected,
        boolean scrollable,
        boolean editable,
        boolean password,
        List<View> children) {
    static View read(Object value) {
        return new View(
                Json.text(value, "class"),
                Json.text(value, "id"),
                Json.text(value, "text"),
                Json.text(value, "hint"),
                Json.text(value, "description"),
                Bounds.read(Json.field(value, "bounds")),
                Json.bool(value, "clickable"),
                Json.bool(value, "focusable"),
                Json.bool(value, "focused"),
                Json.bool(value, "enabled"),
                Json.bool(value, "checkable"),
                Json.bool(value, "checked"),
                Json.bool(value, "selected"),
                Json.bool(value, "scrollable"),
                Json.bool(value, "editable"),
                Json.bool(value, "password"),
                Json.list(Json.field(value, "children"), View::read));
    }
}
