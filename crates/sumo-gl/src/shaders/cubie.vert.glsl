layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec3 a_normal;
layout(location = 2) in vec4 a_model_col0;
layout(location = 3) in vec4 a_model_col1;
layout(location = 4) in vec4 a_model_col2;
layout(location = 5) in vec4 a_model_col3;
layout(location = 6) in vec4 a_color;
layout(location = 7) in float a_uv_gloss;

uniform mat4 u_view_proj;

out vec3 v_world_pos;
out vec3 v_world_normal;
out vec4 v_color;
out float v_uv_gloss;

void main() {
    mat4 model = mat4(a_model_col0, a_model_col1, a_model_col2, a_model_col3);
    vec4 world_pos = model * vec4(a_pos, 1.0);

    mat3 m = mat3(model);
    mat3 normal_mat = mat3(
        cross(m[1], m[2]),
        cross(m[2], m[0]),
        cross(m[0], m[1])
    );
    vec3 n = normal_mat * a_normal;
    float n_len2 = dot(n, n);
    v_world_normal = (n_len2 > 1e-12) ? (n * inversesqrt(n_len2)) : vec3(0.0, 1.0, 0.0);

    v_world_pos = world_pos.xyz;
    v_color = a_color;
    v_uv_gloss = a_uv_gloss;
    gl_Position = u_view_proj * world_pos;
}
