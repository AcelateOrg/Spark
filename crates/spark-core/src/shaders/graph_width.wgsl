
fn spark_g_divideWIDTH(a: TYPE, b: TYPE) -> TYPE {
    let small = TYPE(1e-6);
    return a / select(b, small, abs(b) < small);
}

// Works in both directions, unlike the built-in one.
fn spark_g_smoothWIDTH(low: TYPE, high: TYPE, x: TYPE) -> TYPE {
    let t = clamp(spark_g_divideWIDTH(x - low, high - low), TYPE(0.0), TYPE(1.0));
    return t * t * (3.0 - 2.0 * t);
}
