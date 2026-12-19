// Original cut-paper product illustrations. Every scene uses the same item
// drawings as the catalogue. The only inputs here are authored constants.
const gradient = (id, colors, x = 1, y = 0) =>
  `<linearGradient id="${id}" x2="${x}" y2="${y}">${colors
    .split(" ")
    .map(
      (c, i, a) => `<stop offset="${i / (a.length - 1)}" stop-color="#${c}"/>`,
    )
    .join("")}</linearGradient>`;
const defs = `<defs>
${gradient("clay", "873625 cd5230 e97b4a d85b37 aa3b21", 1, 0.2)}
${gradient("red", "f79459 de6741 bb4328 8d291b", 0.4, 1)}
${gradient("oak", "885135 c58d5d dcac78 c28450 905737", 1, 0.07)}
${gradient("sand", "b38e63 eace9f fdf1d5 e4c390 c2a075")}
${gradient("stem", "37322c 9a7a4e ddb783 866141 4b372a")}
${gradient("ink", "1e2926 45534d 23312c 14231d")}
${gradient("moss", "354533 697655 909269 616943 333f29")}
${gradient("honey", "6f2913 ad481b e88831 f4ac51 b75014 863209")}
${gradient("linen", "bda681 e4cc9e fbeed0 efe2c6 c6ae88")}
${gradient("blue", "293f52 506e88 8799a6 607e98 233747")}
${gradient("wall", "ede8dc e7e1d1 d5cab6", 0.93, 0.36)}
${gradient("floor", "c8b392 eadbc1", 0, 1)}
<radialGradient id="shade"><stop stop-color="#332018" stop-opacity=".45"/><stop offset="1" stop-color="#604020" stop-opacity="0"/></radialGradient>
<pattern id="rib" width="7" height="10" patternUnits="userSpaceOnUse"><path d="M1 0v10" stroke="#382714" opacity=".3"/><path d="M3 0v10" stroke="#fffce1" opacity=".4"/></pattern>
<pattern id="grain" width="8" height="5" patternUnits="userSpaceOnUse"><path d="M0 4h8" stroke="#352417" opacity=".12"/><path d="M5 2h3" stroke="#ffeed0" opacity=".28"/></pattern>
<filter id="paper"><feTurbulence type="fractalNoise" baseFrequency=".67" numOctaves="3" stitchTiles="stitch"/><feColorMatrix type="saturate" values="0"/></filter>
</defs>`;
const fill = (c) => (c.startsWith("#") ? c : "url(#" + c + ")");
const path = (d, c) => `<path d="${d}" fill="${fill(c)}"/>`;
const stroke = (d, c, w = 2) =>
  `<path d="${d}" fill="none" stroke="${fill(c)}" stroke-width="${w}" stroke-linecap="round" stroke-linejoin="round"/>`;
const box = (x, y, w, h, c, r = 0) =>
  `<rect x="${x}" y="${y}" width="${w}" height="${h}" rx="${r}" fill="${fill(c)}"/>`;
const oval = (x, y, w, h, c) =>
  `<ellipse cx="${x}" cy="${y}" rx="${w}" ry="${h}" fill="${fill(c)}"/>`;
const layer = (x, y, s, content) =>
  `<g transform="translate(${x} ${y}) scale(${s})">${content}</g>`;
const fade = (a, s) => `<g opacity="${a}">${s}</g>`;
const shadow = (y = 320, x = 196, w = 150) => oval(x, y, w, 21, "shade");
const texture = (w, h) =>
  `<rect width="${w}" height="${h}" filter="url(#paper)" opacity=".115"/>`;
function svg(width, height, body) {
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">${defs}${body}</svg>`;
}

const chair =
  shadow(338, 206, 173) +
  path("M235 178l5 139h-11l-23-142z", "#632417") +
  path("M131 178l-22 146H98l9-148z", "clay") +
  path("M105 99q2-9 12-9t11 9l4 101-26-8z", "red") +
  path("M290 81q-4-9-13-7t-9 9l10 117 20-6z", "red") +
  path(
    "M95 70Q96 44 131 38Q216 19 287 38Q324 48 320 78l-6 34Q312 130 287 124Q218 109 121 132Q101 136 100 118z",
    "clay",
  ) +
  path(
    "M101 68Q106 50 136 44Q213 27 285 43Q318 51 318 74L313 109Q310 128 290 120Q215 104 119 127Q106 129 105 116z",
    "red",
  ) +
  stroke("M110 57Q188 23 288 42", "#ffaf75", 2) +
  path(
    "M91 188Q79 175 109 166Q196 146 290 169L323 191v12Q323 218 301 220L144 226Q127 226 112 214L91 200z",
    "#8a2a19",
  ) +
  path(
    "M91 185Q74 166 122 163L244 160Q278 158 295 171L321 189Q330 206 306 208L151 211Q132 212 117 203z",
    "clay",
  ) +
  stroke("M94 181Q129 209 146 208L309 205", "#f28d5a", 2) +
  path("M138 210h25l-13 142h-12z", "clay") +
  path("M292 207h22l12 136h-13z", "clay") +
  path("M155 225l3 13 140-6-4-16z", "red") +
  stroke("M106 91Q203 69 301 85", "#efa075", 1);

const sideboard =
  shadow(299, 205, 192) +
  box(65, 242, 14, 57, "ink") +
  box(321, 242, 14, 57, "ink") +
  path("M32 130L72 107H332L368 130z", "#dfac76") +
  box(32, 130, 336, 133, "oak", 2) +
  box(43, 142, 315, 108, "#4f2e21") +
  box(45, 144, 153, 104, "oak") +
  box(202, 144, 154, 104, "oak") +
  box(45, 144, 153, 104, "rib") +
  box(202, 144, 154, 104, "rib") +
  box(180, 172, 7, 44, "stem", 3) +
  box(214, 172, 7, 44, "stem", 3);

const pendant =
  box(197, -40, 5, 170, "ink") +
  box(182, 108, 36, 51, "stem", 4) +
  path(
    "M177 133Q98 140 86 230Q78 276 200 275Q322 276 314 230Q302 140 223 133z",
    "honey",
  ) +
  path(
    "M177 133Q98 140 86 230Q78 276 200 275Q322 276 314 230Q302 140 223 133z",
    "rib",
  ) +
  oval(200, 254, 108, 21, "#a34c1e") +
  oval(200, 252, 104, 19, "sand") +
  oval(200, 249, 28, 21, "#fff8df");

const vase =
  shadow(321, 205, 120) +
  path(
    "M149 74H251L239 152Q313 183 291 249Q277 296 256 320H144Q124 296 109 249Q87 183 161 152z",
    "moss",
  ) +
  oval(200, 74, 51, 9, "#969f7e") +
  oval(200, 74, 45, 6, "#263826") +
  stroke("M138 194Q108 238 160 300", "#92a07b", 4);

function cabinet(scale = 1) {
  return layer(
    200 - 200 * scale,
    320 - 320 * scale,
    scale,
    shadow(314, 206, 200) +
      path("M70 154L55 310h11l25-155zM329 154l13 156h-12l-22-155z", "oak") +
      path("M124 145l-8 145h-10l-6-145zM277 145l9 145h11l6-145z", "#805338") +
      box(82, 153, 234, 37, "oak") +
      path("M17 139l44-36h277l46 36z", "#dba571") +
      box(17, 139, 367, 21, "oak", 3) +
      box(17, 139, 367, 21, "grain") +
      box(134, 164, 132, 22, "#895a35", 4) +
      box(136, 165, 128, 19, "oak") +
      box(180, 168, 41, 4, "#5b402c", 1),
  );
}
function lamp(floor) {
  const color = floor ? "ink" : "linen";
  return (
    shadow(329, 200, 119) +
    oval(200, 322, 83, 12, "stem") +
    oval(200, 317, 79, 11, "#ab8850") +
    box(193, 100, 14, 218, "stem") +
    (floor
      ? ""
      : oval(200, 264, 50, 53, "sand") + oval(200, 264, 50, 53, "rib")) +
    path("M119 68H281L316 190H84z", color) +
    path("M119 68H281L316 190H84z", "rib") +
    oval(200, 68, 81, 8, floor ? "#454b42" : "#fff7dd") +
    oval(200, 190, 116, 14, "sand") +
    stroke("M258 197v33", "#6b4d2e", 2) +
    oval(258, 233, 4, 5, "stem")
  );
}
function fold(c, y) {
  return layer(
    0,
    y,
    1,
    path("M54 175L150 129H318Q342 130 342 156L255 210H66Q34 203 54 175z", c) +
      box(51, 170, 213, 43, c, 20) +
      box(51, 170, 213, 43, "grain", 20) +
      stroke("M58 179Q47 205 79 207H218", "#5c4d39", 2),
  );
}
const blanket =
  shadow(292) + fold("sand", 75) + fold("moss", 34) + fold("moss", -7);
const linens =
  shadow(292) + fold("linen", 75) + fold("blue", 34) + fold("sand", -7);
const cup =
  shadow(291) +
  oval(183, 276, 136, 18, "sand") +
  stroke("M259 162C355 120 344 231 255 237", "clay", 23) +
  path("M85 130H272Q272 276 218 276H140Q85 276 85 130z", "clay") +
  oval(179, 130, 94, 18, "#eda673") +
  oval(179, 131, 84, 14, "#7f3b22") +
  oval(179, 136, 71, 9, "#4d271b");
const bowl =
  shadow(287) +
  path("M56 157Q85 268 156 283H244Q315 268 344 157z", "blue") +
  oval(200, 158, 144, 33, "#9ab1bd") +
  oval(200, 158, 133, 26, "#4b6478") +
  stroke("M83 214Q194 268 317 214", "#d1d9d4", 4);
const tray =
  shadow(265, 200, 182) +
  oval(200, 227, 169, 42, "oak") +
  box(31, 195, 338, 32, "oak") +
  oval(200, 197, 169, 42, "sand") +
  oval(200, 196, 157, 31, "#ae7646") +
  oval(200, 201, 146, 23, "oak");
const basket =
  shadow(313) +
  stroke("M83 140q-23-150 75-1M317 140q23-150-75-1", "oak", 15) +
  path("M69 132L99 306Q197 346 301 306L331 132z", "oak") +
  path("M69 132L99 306Q197 346 301 306L331 132z", "grain") +
  path("M69 132L99 306Q197 346 301 306L331 132z", "rib") +
  oval(200, 130, 132, 30, "sand") +
  oval(200, 130, 121, 22, "#774625");
const shelf =
  shadow(291) +
  box(64, 100, 13, 170, "ink") +
  box(321, 100, 13, 170, "ink") +
  box(30, 137, 340, 19, "oak") +
  box(30, 237, 340, 19, "oak") +
  layer(214, 46, 0.28, vase) +
  layer(36, 164, 0.25, cup);
const task =
  shadow(332) +
  oval(193, 323, 96, 12, "ink") +
  stroke("M194 323l-68-143 113-95", "#23312c", 15) +
  oval(126, 180, 13, 13, "stem") +
  path("M218 103Q286 37 331 171L212 195Q171 121 218 103z", "ink") +
  oval(269, 184, 64, 10, "sand");
const stand =
  shadow(287) +
  path("M57 276L156 144H186L86 268H291L304 285H57z", "blue") +
  path("M209 150h32l99 127h-32z", "blue") +
  box(50, 130, 300, 28, "ink", 8) +
  box(78, 117, 244, 20, "blue", 4);
const bench =
  shadow(288, 200, 186) +
  path("M67 184L45 287H64L90 184zM328 184l22 103h-19l-26-103z", "oak") +
  box(24, 163, 352, 29, "oak", 7) +
  box(24, 163, 352, 29, "grain", 7) +
  path("M24 165L69 137H325L376 165z", "#d8a97e");
const cushion =
  shadow(330) +
  path(
    "M69 61Q180 98 325 61Q297 192 329 325Q184 306 69 326Q104 176 69 61z",
    "blue",
  ) +
  path(
    "M69 61Q180 98 325 61Q297 192 329 325Q184 306 69 326Q104 176 69 61z",
    "grain",
  ) +
  stroke(
    "M82 75Q180 106 314 73Q290 196 315 314Q174 295 84 315Q114 186 82 75",
    "#d4d0bb",
    2,
  );

export const art = {};
const products = [
  cabinet(0.92),
  lamp(false),
  chair,
  blanket,
  shelf,
  pendant,
  cup,
  basket,
  tray,
  task,
  linens,
  sideboard,
  stand,
  bowl,
  lamp(true),
  cushion,
  bench,
  vase,
];
products.forEach((shape, i) => {
  art["NORD-" + (i + 200)] = svg(400, 380, shape);
});
const print =
  box(0, 0, 162, 210, "oak") +
  box(5, 5, 152, 200, "#f1e8d2") +
  oval(78, 100, 54, 54, "#c36038") +
  path("M25 181V118Q106 179 136 120V181Z", "#374639") +
  stroke("M25 118Q106 179 136 120", "#f1e8d2", 6);
const stems =
  stroke(
    "M1096 162Q1105 82 1154 25M1099 140Q1053 99 1045 61M1122 81Q1160 77 1183 52M1096 160L1062 30",
    "#505638",
    2,
  ) +
  path(
    "M1150 30Q1152 5 1177 4Q1167 28 1150 30M1128 69Q1122 36 1131 30Q1138 47 1128 69M1088 126Q1053 125 1043 101Q1062 104 1088 126M1049 78Q1023 60 1029 42Q1049 60 1049 78M1066 48Q1039 25 1055 9Q1065 11 1066 48M1075 77Q1077 45 1099 41Q1091 71 1075 77M1163 68Q1177 38 1199 46Q1182 67 1163 68M1122 78Q1147 95 1160 81Q1140 71 1122 78",
    "moss",
  );
function room(items) {
  return svg(
    1500,
    560,
    box(0, 0, 1500, 560, "wall") +
      box(0, 423, 1500, 137, "floor") +
      fade(
        0.32,
        path(
          "M1250 0H1475L1200 423L718 560H528L995 423ZM1490 0H1700L1425 423L943 560H758L1220 423Z",
          "#fffae7",
        ),
      ) +
      fade(0.12, path("M890 400L706 461H958L1321 399Z", "#352714")) +
      items +
      texture(1500, 560),
  );
}
art["room-0"] = room(
  layer(744, 40, 0.92, print) +
    layer(1135, -7, 0.76, pendant) +
    layer(1005, 140, 1.05, sideboard) +
    layer(1010, 118, 0.43, vase) +
    stems +
    layer(620, 114, 1.16, chair),
);
art["room-1"] = room(
  layer(813, 41, 0.93, pendant) +
    layer(1115, 14, 1.33, lamp(true)) +
    layer(679, 156, 1.08, cabinet()) +
    layer(874, 142, 0.45, cup) +
    layer(800, 327, 0.58, basket),
);
art["room-2"] = room(
  layer(874, 41, 0.9, print) +
    layer(1098, 68, 0.79, shelf) +
    layer(647, 104, 1.25, bench) +
    layer(674, 120, 0.58, cushion) +
    layer(836, 166, 0.48, blanket) +
    layer(969, 211, 0.81, basket),
);
