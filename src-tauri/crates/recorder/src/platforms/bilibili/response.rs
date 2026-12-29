use serde::Deserialize;
use serde::Serialize;

#[derive(Serialize, Deserialize, Debug)]
pub struct GeneralResponse {
    pub code: u8,
    pub message: String,
    pub ttl: u8,
    pub data: Data,
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(untagged)]
pub enum Data {
    VideoSubmit(VideoSubmitData),
    Cover(CoverData),
    VideoTypeList(VideoTypeListData),
}

#[derive(Serialize, Deserialize, Debug)]
pub struct VideoSubmitData {
    pub aid: u64,
    pub bvid: String,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct CoverData {
    pub url: String,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct PreuploadResponse {
    pub endpoint: String,
    pub upos_uri: String,
    pub auth: String,
    pub chunk_size: usize,
    pub biz_id: u64,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct PostVideoMetaResponse {
    pub bucket: String,
    pub key: String,
    pub upload_id: String,
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoTypeListData {
    pub typelist: Vec<Typelist>,
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Typelist {
    pub id: i64,
    pub parent: i64,
    #[serde(rename = "parent_name")]
    pub parent_name: String,
    pub name: String,
    pub description: String,
    pub desc: String,
    #[serde(rename = "intro_original")]
    pub intro_original: String,
    #[serde(rename = "intro_copy")]
    pub intro_copy: String,
    pub notice: String,
    #[serde(rename = "copy_right")]
    pub copy_right: i64,
    pub show: bool,
    pub rank: i64,
    pub children: Vec<Children>,
    #[serde(rename = "max_video_count")]
    pub max_video_count: i64,
    #[serde(rename = "request_id")]
    pub request_id: String,
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Children {
    pub id: i64,
    pub parent: i64,
    #[serde(rename = "parent_name")]
    pub parent_name: String,
    pub name: String,
    pub description: String,
    pub desc: String,
    #[serde(rename = "intro_original")]
    pub intro_original: String,
    #[serde(rename = "intro_copy")]
    pub intro_copy: String,
    pub notice: String,
    #[serde(rename = "copy_right")]
    pub copy_right: i64,
    pub show: bool,
    pub rank: i64,
    #[serde(rename = "max_video_count")]
    pub max_video_count: i64,
    #[serde(rename = "request_id")]
    pub request_id: String,
}
