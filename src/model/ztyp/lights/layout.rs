//! Field layout of the four additional v0x7a metadata types used by static light extensions.
//! Each member specifies a name hash, byte offset, field type, subtype, reference and extra value.
pub(super) type Member = (u32, u32, u8, u8, u16, u32);
pub(super) struct Schema {
    pub tag: u32,
    pub signature: u32,
    pub flags: u32,
    pub size: u32,
    pub members: &'static [Member],
}
pub(super) const LAYOUT: [Schema; 4] = [
    // CExtensionDefLightEffect
    Schema {
        tag: 0x2792_2c43,
        signature: 0x0c69_2064,
        flags: 0x400,
        size: 80,
        members: &[
            (0xe6e1_7f14, 8, 0x4a, 0, 0, 0),  // name
            (0xd895_0703, 16, 0x33, 0, 0, 0), // offsetPosition
            (0x0000_0100, 0, 0x5, 0, 0, 0xf54b_227b),
            (0x1057_9df2, 32, 0x52, 0, 2, 0), // instances
            (0x0000_0100, 0, 0x5, 0, 0, 0xf54b_227b),
            (0xc4e9_6a00, 48, 0x52, 0, 4, 0),
            (0x6a4e_b90f, 64, 0x33, 0, 0, 0),
        ],
    },
    // Inline transform
    Schema {
        tag: 0xd11e_1a9b,
        signature: 0x99b5_ce9c,
        flags: 0x400,
        size: 32,
        members: &[
            (0x0116_6164, 0, 0x34, 0, 0, 0), // position
            (0x6e9c_2bb6, 16, 0x21, 0, 0, 0),
            (0x67d2_6872, 20, 0x11, 0, 0, 0), // flags
        ],
    },
    // Time multiplier
    Schema {
        tag: 0xe947_6573,
        signature: 0x629b_6eee,
        flags: 0x100,
        size: 8,
        members: &[
            (0x699d_d4d9, 0, 0x20, 0, 0, 0),
            (0xfdaf_b23b, 2, 0x20, 0, 0, 0),
            (0xa13c_79ef, 4, 0x20, 0, 0, 0),
            (0x5b92_fa4b, 6, 0x13, 0, 0, 0),
        ],
    },
    // CLightAttrDef
    Schema {
        tag: 0xf54b_227b,
        signature: 0x3868_a4e2,
        flags: 0x400,
        size: 672,
        members: &[
            (0x2685_4738, 0, 0x34, 0, 0, 0),
            (0x3593_c602, 16, 0x17, 0, 0, 0),
            (0xce7e_06a1, 24, 0x17, 0, 0, 0),
            (0x0000_0100, 0, 0x5, 0, 0, 0xd11e_1a9b),
            (0x5d5b_85c4, 32, 0x50, 0, 3, 8),
            (0x30ec_a388, 288, 0x32, 0, 0, 0), // local light origin
            (0x0000_0100, 0, 0x21, 0, 0, 0),
            (0x39a6_25e4, 300, 0x50, 0, 6, 3), // attachment offset
            (0xefcd_993d, 312, 0x21, 0, 0, 0), // intensity
            (0x8a1c_0011, 316, 0x21, 0, 0, 0),
            (0x67d2_6872, 320, 0x15, 0, 0, 0), // flags
            (0x8609_d52c, 324, 0x15, 0, 0, 0), // timeFlags
            (0xcc68_06e8, 328, 0x21, 0, 0, 0), // falloff
            (0x2bb3_42ba, 332, 0x21, 0, 0, 0), // falloffExponent
            (0x4baa_50c5, 336, 0x21, 0, 0, 0),
            (0x291d_3720, 340, 0x21, 0, 0, 0),
            (0x78f8_388f, 344, 0x21, 0, 0, 0),
            (0xb34d_77f7, 348, 0x21, 0, 0, 0),
            (0xdd76_8338, 352, 0x21, 0, 0, 0),
            (0x78d5_68eb, 356, 0x21, 0, 0, 0),
            (0x65a0_3c8b, 360, 0x21, 0, 0, 0), // coronaSize
            (0xa470_b2e2, 364, 0x21, 0, 0, 0),
            (0x38e6_c28a, 368, 0x21, 0, 0, 0), // shadowNearClip
            (0x88a2_b1fb, 372, 0x21, 0, 0, 0), // coronaIntensity
            (0x9639_a173, 376, 0x21, 0, 0, 0), // coronaZBias
            (0x52a8_9335, 380, 0x32, 0, 0, 0),
            (0xcf0d_e827, 392, 0x32, 0, 0, 0),
            (0x93c5_2d2c, 404, 0x4a, 0, 0, 0),
            (0x85e3_8c38, 408, 0x21, 0, 0, 0),
            (0x3ddb_9fa8, 412, 0x21, 0, 0, 0),
            (0x0000_0100, 0, 0x21, 0, 0, 0),
            (0x34df_9828, 416, 0x50, 0, 30, 3), // direction
            (0x0000_0100, 0, 0x21, 0, 0, 0),
            (0x8e6f_0ba9, 428, 0x50, 0, 32, 3), // tangent
            (0x455c_3938, 440, 0x21, 0, 0, 0),  // coneInnerAngle
            (0xf8d9_e344, 444, 0x21, 0, 0, 0),  // coneOuterAngle
            (0x70be_2fda, 448, 0x21, 0, 0, 0),
            (0xaf46_92b6, 452, 0x21, 0, 0, 0),
            (0x47d5_d47a, 456, 0x21, 0, 0, 0),
            (0xca68_4e56, 460, 0x21, 0, 0, 0),
            (0xb89d_aac1, 464, 0x21, 0, 0, 0),
            (0x407a_ff5f, 468, 0x21, 0, 0, 0),
            (0x4f40_9cea, 472, 0x21, 0, 0, 0),
            (0x0000_0100, 0, 0x21, 0, 0, 0),
            (0x2d3f_79c0, 476, 0x50, 0, 43, 3), // extents
            (0x2d69_83cd, 488, 0x21, 0, 0, 0),
            (0x0f2b_5a97, 492, 0x21, 0, 0, 0),
            (0x117a_fc4f, 496, 0x21, 0, 0, 0),
            (0x684c_08c5, 500, 0x15, 0, 0, 0), // extraFlags
            (0x345d_14ad, 504, 0x21, 0, 0, 0),
            (0x3f4c_1bb0, 508, 0x21, 0, 0, 0),
            (0x9c23_d4e9, 512, 0x21, 0, 0, 0),
            (0x3838_57ea, 516, 0x21, 0, 0, 0),
            (0x8abd_8e7e, 520, 0x21, 0, 0, 0),
            (0x5b23_9a55, 524, 0x21, 0, 0, 0),
            (0x1af3_27e3, 528, 0x21, 0, 0, 0),
            (0xc11a_f51b, 532, 0x21, 0, 0, 0),
            (0x26a0_71fb, 536, 0x21, 0, 0, 0),
            (0x31ff_ed24, 540, 0x21, 0, 0, 0),
            (0xfece_abaa, 544, 0x21, 0, 0, 0),
            (0x2ebe_653a, 548, 0x21, 0, 0, 0),
            (0x208d_587d, 552, 0x21, 0, 0, 0),
            (0xb4b0_5cf2, 556, 0x21, 0, 0, 0),
            (0x0963_b563, 560, 0x21, 0, 0, 0),
            (0x357b_d87a, 564, 0x21, 0, 0, 0),
            (0x6be3_c474, 568, 0x21, 0, 0, 0),
            (0x11b3_d678, 572, 0x15, 0, 0, 0),
            (0x0929_99c9, 576, 0x5, 0, 0, 0xe947_6573),
            (0x575e_428d, 584, 0x21, 0, 0, 0),
            (0x6665_7d69, 588, 0x15, 0, 0, 0), // lightId
            (0xd08d_1113, 592, 0x21, 0, 0, 0),
            (0xa13c_79ef, 596, 0x21, 0, 0, 0),
            (0xced2_2a4c, 600, 0x15, 0, 0, 0),
            (0xca4b_a271, 604, 0x4d, 14, 0, 0), // boneId
            (0x5812_2c00, 608, 0x15, 0, 0, 0),
            (0x71ae_3998, 612, 0x21, 0, 0, 0),
            (0xba37_aee2, 616, 0x21, 0, 0, 0),
            (0x8411_52d4, 620, 0x21, 0, 0, 0),
            (0xc078_72a9, 624, 0x20, 0, 0, 0),
            (0xedac_cd15, 626, 0x20, 0, 0, 0),
            (0x4855_cde5, 628, 0x20, 0, 0, 0),
            (0x0da3_d86e, 630, 0x20, 0, 0, 0),
            (0xd4e2_46a7, 632, 0x20, 0, 0, 0),
            (0xce17_3911, 634, 0x20, 0, 0, 0),
            (0x2f9a_e79a, 636, 0x20, 0, 0, 0),
            (0xe9ee_a6f9, 638, 0x20, 0, 0, 0),
            (0xc43c_3578, 640, 0x20, 0, 0, 0),
            (0x0000_0100, 0, 0x11, 0, 0, 0),
            (0x8822_fbce, 642, 0x50, 0, 87, 3),
            (0x0000_0100, 0, 0x11, 0, 0, 0),
            (0x3a61_5dea, 645, 0x50, 0, 89, 3),
            (0x0000_0100, 0, 0x11, 0, 0, 0),
            (0x5bdc_13e3, 648, 0x50, 0, 91, 3), // colour
            (0xe444_7b12, 651, 0x11, 0, 0, 0),  // flashiness
            (0x5148_e7b3, 652, 0x11, 0, 0, 0),
            (0x4df5_5f03, 653, 0x11, 0, 0, 0), // lightFadeDistance
            (0x73e3_2c64, 654, 0x11, 0, 0, 0), // shadowFadeDistance
            (0xf769_8288, 655, 0x11, 0, 0, 0), // specularFadeDistance
            (0x7b33_e620, 656, 0x11, 0, 0, 0), // volumetricFadeDistance
            (0x1cbb_be30, 657, 0x11, 0, 0, 0), // lightType
            (0x951b_dd14, 658, 0x11, 0, 0, 0), // groupId
            (0xdae9_3379, 659, 0x11, 0, 0, 0), // shadowBlur
            (0xed7c_0c96, 660, 0x11, 0, 0, 0),
            (0x2654_2706, 661, 0x11, 0, 0, 0), // lightHash
            (0xda36_2409, 662, 0x1, 0, 0, 0),
            (0x7fd1_9748, 663, 0x1, 0, 0, 0),
            (0x6acd_a1ef, 664, 0x1, 0, 0, 0),
        ],
    },
];
