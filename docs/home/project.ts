export type Clip = {
  start: number;
  length: number;
  label: string;
  note: string;
  scene: "dusk" | "forest" | "sea";
};

export const MATERIALS: Clip[] = [
  { start: 0, length: 52, label: "01 山路.mp4", note: "傍晚出发", scene: "dusk" },
  { start: 52, length: 47, label: "02 林间.mp4", note: "穿过松林", scene: "forest" },
  { start: 99, length: 41, label: "03 海岸.mp4", note: "沿岸散步", scene: "sea" },
];
