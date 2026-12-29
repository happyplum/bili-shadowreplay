/** Video sources accepted by material import and the upload file picker. */
const formats = ["MP4", "MKV", "AVI", "MOV", "WMV", "FLV", "M4V", "WebM"];

export const VIDEO_EXTENSIONS = formats.map((label) => label.toLowerCase());
export const VIDEO_FORMAT_LABELS = formats.join(", ");
