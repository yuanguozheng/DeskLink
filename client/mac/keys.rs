// Apple virtual key code to evdev X11 keycode. Zero is ignored.
// Modifiers arrive separately via flagsChanged:. Cmd+C/V menu equivalents
// don't replace the physical keys used by plain typing and Ctrl shortcuts.
#[rustfmt::skip]
pub const KEYS: [u8; 128] = [
    // 0x00  A    S    D    F    H    G    Z    X    C    V   ISO   B    Q    W    E    R
             38,  39,  40,  41,  43,  42,  52,  53,  54,  55,  94,  56,  24,  25,  26,  27,
    // 0x10  Y    T    1    2    3    4    6    5    =    9    7    -    8    0    ]    O
             29,  28,  10,  11,  12,  13,  15,  14,  21,  18,  16,  20,  17,  19,  35,  32,
    // 0x20  U    [    I    P   Ret   L    J    '    K    ;    \    ,    /    N    M    .
             30,  34,  31,  33,  36,  46,  44,  48,  45,  47,  51,  59,  61,  57,  58,  60,
    // 0x30  Tab Space Grave Backspace  -  Esc
             23,  65,  49,  22,   0,   9,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,
    // 0x40 F17  KP.   -   KP*   -   KP+   -    -    -    -    -   KP/  KPEnt -   KP-  F18
            195,  91,   0,  63,   0,  86,   0,   0,   0,   0,   0, 106, 104,   0,  82, 196,
    // 0x50 F19  KP=  KP0  KP1  KP2  KP3  KP4  KP5  KP6  KP7  F20  KP8  KP9
            197, 125,  90,  87,  88,  89,  83,  84,  85,  79, 198,  80,  81,   0,   0,   0,
    // 0x60  F5   F6   F7   F3   F8   F9   -   F11   -   F13  F16  F14   -   F10   -   F12
             71,  72,  73,  69,  74,  75,   0,  95,   0, 191, 194, 192,   0,  76,   0,  96,
    // 0x70  -   F15  Ins Home  PgUp Del   F4  End   F2  PgDn  F1  Left Right Down Up    -
              0, 193, 118, 110, 112, 119,  70, 115,  68, 117,  67, 113, 114, 116, 111,   0,
];
