// What `mix` in mix.h does, for the RX 9070 (gfx1201), one word for each thread.
// s0 from, s2 to, s4 a sparse range with memory in a part of it, s6 one with none,
// s8 key, s9 how often.
.amdgcn_target "amdgcn-amd-amdhsa--gfx1201"
.text
.globl mix
.p2align 8
.type mix,@function
mix:
  v_and_b32_e32 v0, 0x3ff, v0
  s_lshl_b32 s10, ttmp9, 6
  v_add_nc_u32_e32 v0, s10, v0
  v_lshlrev_b32_e32 v1, 2, v0
  v_and_b32_e32 v2, 0x3ffffc, v1
  global_load_b32 v3, v1, s[0:1]
  global_load_b32 v4, v2, s[4:5]
  global_load_b32 v5, v2, s[6:7]
  s_wait_loadcnt 0x0
  v_add3_u32 v3, v3, v4, v5
.Lagain:
  v_mul_lo_u32 v3, v3, 0x9e3779b1
  v_add_nc_u32_e32 v3, v3, v0
  v_xor_b32_e32 v3, s8, v3
  v_alignbit_b32 v3, v3, v3, 19
  s_add_i32 s9, s9, -1
  s_cmp_lg_u32 s9, 0
  s_cbranch_scc1 .Lagain
  global_store_b32 v1, v3, s[2:3]
  s_endpgm
.rept 64
  s_code_end
.endr
.Lend:
.size mix, .Lend-mix

.rodata
.p2align 6
.amdhsa_kernel mix
  .amdhsa_user_sgpr_count 10
  .amdhsa_next_free_vgpr 6
  .amdhsa_next_free_sgpr 12
  .amdhsa_wavefront_size32 1
  .amdhsa_workgroup_processor_mode 0
  .amdhsa_system_sgpr_workgroup_id_x 1
  .amdhsa_system_sgpr_workgroup_id_y 0
  .amdhsa_system_sgpr_workgroup_id_z 0
.end_amdhsa_kernel
