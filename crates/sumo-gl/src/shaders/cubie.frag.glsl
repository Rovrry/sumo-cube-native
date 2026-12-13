in vec3 v_world_pos;
in vec3 v_world_normal;
in vec4 v_color;
in float v_uv_gloss;

uniform vec3 u_camera_eye;

out vec4 frag_color;

void main() {
    float n_len2 = dot(v_world_normal, v_world_normal);
    vec3 N = (n_len2 > 1e-12) ? (v_world_normal * inversesqrt(n_len2)) : vec3(0.0, 1.0, 0.0);
    if (!gl_FrontFacing) {
        N = -N;
    }

    vec3 view_vec = u_camera_eye - v_world_pos;
    float v_len2 = dot(view_vec, view_vec);
    vec3 V = (v_len2 > 1e-12) ? (view_vec * inversesqrt(v_len2)) : vec3(0.0, 0.0, 1.0);

    // 3-point studio lighting: warm key, cool fill, back/silhouette rim
    vec3 key_dir = normalize(vec3(-0.42, 0.76, 0.65));
    vec3 fill_dir = normalize(vec3(0.65, -0.25, 0.55));
    vec3 rim_dir = normalize(vec3(0.18, 0.52, -0.84));

    float hemi = 0.5 + 0.5 * N.y;
    vec3 ambient = mix(vec3(0.24, 0.26, 0.30), vec3(0.36, 0.37, 0.40), hemi);

    float key_diff = max(dot(N, key_dir), 0.0);
    float fill_diff = max(dot(N, fill_dir), 0.0);
    float rim_diff = max(dot(N, rim_dir), 0.0);

    vec3 diffuse_light = ambient
        + vec3(0.68, 0.67, 0.65) * key_diff
        + vec3(0.26, 0.29, 0.34) * fill_diff
        + vec3(0.22, 0.25, 0.30) * rim_diff;

    // Blinn-Phong UV specular gloss scaled by v_uv_gloss (0.0 matte slate -> 1.0 glossy UV)
    float gloss = clamp(v_uv_gloss, 0.0, 1.0);
    vec3 specular = vec3(0.0);
    if (gloss > 0.001) {
        vec3 key_half = normalize(key_dir + V);
        vec3 fill_half = normalize(fill_dir + V);
        float shininess = mix(24.0, 72.0, gloss);
        float key_ndoth = max(dot(N, key_half), 0.0);
        float fill_ndoth = max(dot(N, fill_half), 0.0);
        float key_spec = (key_ndoth > 0.0) ? pow(key_ndoth, shininess) : 0.0;
        float fill_spec = (fill_ndoth > 0.0) ? pow(fill_ndoth, shininess * 0.75) : 0.0;
        specular = (vec3(0.36, 0.36, 0.38) * key_spec + vec3(0.12, 0.14, 0.18) * fill_spec) * gloss;
    }

    // Subtle Fresnel rim separation for dark-slate bodies/stickers on dark backgrounds
    float fresnel_base = clamp(1.0 - max(dot(N, V), 0.0), 0.0, 1.0);
    float fresnel = (fresnel_base > 0.0) ? pow(fresnel_base, 3.2) : 0.0;
    vec3 rim_glow = vec3(0.14, 0.17, 0.22) * fresnel * (0.45 + 0.55 * max(N.y * 0.5 + 0.5, 0.25));

    vec3 lit = clamp(v_color.rgb * diffuse_light + specular + rim_glow, 0.0, 1.0);
    frag_color = vec4(lit, v_color.a);
}
