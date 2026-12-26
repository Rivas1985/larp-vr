// Source program, ray sites, DXIL digest of the release package and local SDK build.
// Restrict the offset to known bundled GI programs. Never patch mod shaders.
const PROBES: &[(&str, usize, u128, u128)] = &[
    ("0f9382de73901605", 3, 0x7a28422526512970fa66a6c7d39afa25, 0xaf8fe42bc2fa7d4d99c03482c68779d5),
    ("306e8053bb5c7b83", 5, 0x9147c72c00d45c9061655931fca6e97c, 0x75a3c54e7c9db9787ff713d85a19144d),
    ("3adb6fc86da11a5b", 3, 0x29d66ed24f74c335ca953844de9c0b1f, 0xb4bc5a3350bdb8be7f2e8ab7d9b570b0),
    ("47c46db387f30d7e", 1, 0x06d349c675efaa6d0287edc8029466bd, 0x674a922b566ec73f9b5d8dac55527c6e),
    ("645f920002a6a43f", 1, 0x875baafa54b8746a2988ef6be004bc78, 0xcd85b08b9ab663e4515cdcd7ae667d4f),
    ("9ac4b1d124bf5473", 3, 0x2ad619e7a93c6440adbb7309d43f2636, 0xdeb3177ff3f39a0d36f574a240bd418a),
    ("be1e7049f0bd75d0", 1, 0xdd97f383b72f66a697dc640ce402eb17, 0xcc4fd80d2ca3d36c3a67ef64d8a22442),
    ("c44697c4f620d86e", 1, 0xdd97f383b72f66a697dc640ce402eb17, 0xcc4fd80d2ca3d36c3a67ef64d8a22442),
    ("ca91c1392fd098a4", 5, 0xd9b1ed4b221a0d454fa544748b9f82f7, 0xd8d129e2098ba95f7a86288c913fc661),
    ("d5f6125b52723fc9", 5, 0xd9b1ed4b221a0d454fa544748b9f82f7, 0xd8d129e2098ba95f7a86288c913fc661),
    ("f22a76fcb967ee59", 5, 0xe769f3a4718b20b028a4b36bb972a980, 0xcb2f5bd36bbb560fba9a03eb3f435c43),
    ("f76abe011ea678b3", 3, 0x7a28422526512970fa66a6c7d39afa25, 0xaf8fe42bc2fa7d4d99c03482c68779d5),
];

// Native Stereo local-light shadow tracers for the bundled shaders.
// These IDs are independent of the GI allowlist above.
const LOCAL_SHADOWS: &[(&str, u128)] = &[
    ("002e93a6cc2aa355", 0x0b47448cc83a41fdaf7d069f9c9aa16b),
    ("07c93bfb77fecebb", 0xfc9b89faeb3ae0b86cf92cbfc40439af),
    ("0e64f14fae060d04", 0x9d68b42f3b3eb50de260450c5c5752a5),
    ("4e816e1ef600ddcf", 0x0952106e812430a059cded5a1d31a5b3),
    ("559d9f0184e15fe3", 0x21fabb32ea22ad7e829b7ec2e398762d),
    ("96ccb14ef981fd85", 0x2a3fbb02cb928ece1490ee51deebb64f),
    ("dbdbf36298727135", 0xbb81c53c6d8ae1c16fb186504c9648b5),
];
