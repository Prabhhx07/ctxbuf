use ctxbuf::semantic::{dot_i8_cosine, quantize_f32_to_i8};

#[test]
fn test_int8_quantization_preserves_cosine_similarity() {
    let a = [0.6f32, 0.8, 0.0, 0.1];
    let b = [0.58f32, 0.81, 0.02, 0.09];
    let c = [-0.8f32, 0.6, 0.0, -0.1];

    let (sa, qa) = quantize_f32_to_i8(&a);
    let (sb, qb) = quantize_f32_to_i8(&b);
    let (sc, qc) = quantize_f32_to_i8(&c);

    let sim_ab = dot_i8_cosine(&qa, sa, &qb, sb);
    let sim_ac = dot_i8_cosine(&qa, sa, &qc, sc);
    assert!(sim_ab > 0.99, "expected high similarity, got {sim_ab}");
    assert!(sim_ac < 0.1, "expected low similarity, got {sim_ac}");
}
