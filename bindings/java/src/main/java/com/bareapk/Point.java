package com.bareapk;

import java.util.List;

/** A place on the screen: pixels from the left and from the top. */
public record Point(double x, double y) {
    List<Double> list() {
        return List.of(x, y);
    }
}
