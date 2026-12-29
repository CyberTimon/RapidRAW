use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager};

use crate::app::state::AppState;
use crate::export::settings::ConflictAction;
use crate::render::color_space::OutputColorSpace;
use crate::render::display_color::{DisplayColorMode, MonitorColor};

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SortCriteria {
    pub key: String,
    pub order: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct FilterCriteria {
    pub rating: i8,
    pub raw_status: String,
    #[serde(default)]
    pub edited_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flag_status: Option<String>,
    #[serde(default)]
    pub colors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating_operator: Option<String>,
}

impl Default for FilterCriteria {
    fn default() -> Self {
        Self {
            rating: 0,
            raw_status: "all".to_string(),
            edited_status: Some("all".to_string()),
            flag_status: None,
            colors: Vec::new(),
            rating_operator: None,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct FolderTreeSort {
    pub key: String,
    pub order: String,
}

impl Default for FolderTreeSort {
    fn default() -> Self {
        Self {
            key: "name".to_string(),
            order: "asc".to_string(),
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct LastFolderState {
    #[serde(default)]
    pub current_folder_path: Option<String>,
    #[serde(default)]
    pub expanded_folders: Vec<String>,
    #[serde(default)]
    pub active_album_id: Option<String>,
    #[serde(default)]
    pub expanded_album_groups: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct MyLens {
    pub maker: String,
    pub model: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct CustomAspectRatio {
    pub width: f64,
    pub height: f64,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum GainMapMode {
    #[default]
    Auto,
    Never,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum EditInMode {
    #[default]
    Original,
    Rendered,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EditInApp {
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub args: String,
    #[serde(default)]
    pub mode: EditInMode,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum PasteMode {
    Merge,
    Replace,
}

pub fn all_available_adjustments() -> HashSet<String> {
    [
        "exposure",
        "brightness",
        "contrast",
        "curves",
        "pointCurves",
        "parametricCurve",
        "curveMode",
        "highlights",
        "shadows",
        "whites",
        "blacks",
        "toneMapper",
        "cameraMatch",
        "temperature",
        "tint",
        "whiteBalance",
        "saturation",
        "vibrance",
        "hsl",
        "hue",
        "colorGrading",
        "colorCalibration",
        "monochromeEnabled",
        "monochromeFilm",
        "monochromeFilterHue",
        "monochromeFilterStrength",
        "monochromeMix",
        "monochromeToning",
        "clarity",
        "structure",
        "dehaze",
        "sharpness",
        "sharpnessThreshold",
        "centré",
        "centréX",
        "centréY",
        "lumaNoiseReduction",
        "colorNoiseReduction",
        "aiDenoiseEnabled",
        "aiDenoiseMethod",
        "aiDenoiseAmount",
        "aiDenoiseDetail",
        "aiUpscaleEnabled",
        "aiUpscaleDetail",
        "shakeReductionEnabled",
        "chromaticAberrationRedCyan",
        "chromaticAberrationBlueYellow",
        "negativeConversionEnabled",
        "negativeRedWeight",
        "negativeGreenWeight",
        "negativeBlueWeight",
        "negativeExposure",
        "negativeContrast",
        "vignetteAmount",
        "vignetteFeather",
        "vignetteMidpoint",
        "vignetteRoundness",
        "vignetteCenterX",
        "vignetteCenterY",
        "grainAmount",
        "grainRoughness",
        "grainSize",
        "lutIntensity",
        "lutName",
        "lutPath",
        "lutSize",
        "lutData",
        "lutIsSceneReferred",
        "glowAmount",
        "halationAmount",
        "flareAmount",
        "lensBlurEnabled",
        "lensBlurAmount",
        "lensBlurDiffusion",
        "lensBlurShape",
        "lensBlurMinDepth",
        "lensBlurMaxDepth",
        "lensBlurMinFade",
        "lensBlurMaxFade",
        "fogEnabled",
        "fogAmount",
        "fogStart",
        "fogDensity",
        "fogHeight",
        "fogVariation",
        "fogGlow",
        "fogTemperature",
        "fogTint",
        "motionBlurAmount",
        "motionBlurAngle",
        "motionBlurType",
        "motionBlurLayer",
        "motionBlurHighlights",
        "motionBlurDepthEnabled",
        "motionBlurDepth",
        "pixelateAmount",
        "relightEnabled",
        "relightLights",
        "relightAmbient",
        "relightSoftness",
        "relightShine",
        "relightShadows",
        "relightShadowSoftness",
        "crop",
        "aspectRatio",
        "rotation",
        "flipHorizontal",
        "flipVertical",
        "orientationSteps",
        "transformDistortion",
        "transformVertical",
        "transformHorizontal",
        "transformRotate",
        "transformAspect",
        "transformScale",
        "transformXOffset",
        "transformYOffset",
        "masks",
        "lensCorrectionMode",
        "lensMaker",
        "lensModel",
        "lensDistortionAmount",
        "lensVignetteAmount",
        "lensTcaAmount",
        "lensDistortionEnabled",
        "lensTcaEnabled",
        "lensVignetteEnabled",
        "guidedPerspective",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

pub fn default_included_adjustments() -> HashSet<String> {
    let mut defaults = all_available_adjustments();

    let off_by_default = [
        "crop",
        "aspectRatio",
        "rotation",
        "flipHorizontal",
        "flipVertical",
        "orientationSteps",
        "transformDistortion",
        "transformVertical",
        "transformHorizontal",
        "transformRotate",
        "transformAspect",
        "transformScale",
        "transformXOffset",
        "transformYOffset",
        "masks",
        "lensCorrectionMode",
        "lensMaker",
        "lensModel",
        "lensDistortionAmount",
        "lensVignetteAmount",
        "lensTcaAmount",
        "lensDistortionEnabled",
        "lensTcaEnabled",
        "lensVignetteEnabled",
        "guidedPerspective",
    ];

    for item in off_by_default.iter() {
        defaults.remove(*item);
    }

    defaults
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct CopyPasteSettings {
    pub mode: PasteMode,
    #[serde(default = "default_included_adjustments")]
    pub included_adjustments: HashSet<String>,
    #[serde(default)]
    pub known_adjustments: HashSet<String>,
    #[serde(default)]
    pub auto_sync: bool,
}

impl Default for CopyPasteSettings {
    fn default() -> Self {
        Self {
            mode: PasteMode::Merge,
            included_adjustments: default_included_adjustments(),
            known_adjustments: all_available_adjustments(),
            auto_sync: false,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ExportPreset {
    pub id: String,
    pub name: String,
    pub file_format: String,
    pub jpeg_quality: u8,
    pub enable_resize: bool,
    pub resize_mode: String,
    pub resize_value: u32,
    pub dont_enlarge: bool,
    pub keep_metadata: bool,
    pub strip_gps: bool,
    pub filename_template: String,
    pub enable_watermark: bool,
    pub watermark_path: Option<String>,
    pub watermark_anchor: Option<String>,
    pub watermark_scale: f32,
    pub watermark_spacing: f32,
    #[serde(default)]
    pub watermark_offset_x: Option<f32>,
    #[serde(default)]
    pub watermark_offset_y: Option<f32>,
    pub watermark_opacity: f32,
    #[serde(default)]
    pub watermark_source: Option<String>,
    #[serde(default)]
    pub watermark_text: Option<String>,
    #[serde(default)]
    pub watermark_font: Option<String>,
    #[serde(default)]
    pub watermark_font_weight: Option<u16>,
    #[serde(default)]
    pub watermark_color: Option<String>,
    #[serde(default)]
    pub export_masks: Option<bool>,
    #[serde(default)]
    pub export_original: Option<bool>,
    #[serde(default)]
    pub original_crop: Option<bool>,
    #[serde(default)]
    pub original_keep_exposure: Option<bool>,
    #[serde(default)]
    pub preserve_folders: Option<bool>,
    #[serde(default)]
    pub enable_pad: Option<bool>,
    #[serde(default)]
    pub pad_ratio_width: Option<f32>,
    #[serde(default)]
    pub pad_ratio_height: Option<f32>,
    #[serde(default)]
    pub pad_color: Option<String>,
    #[serde(default)]
    pub enable_border: Option<bool>,
    #[serde(default)]
    pub border_basis: Option<String>,
    #[serde(default)]
    pub border_horizontal_percent: Option<f32>,
    #[serde(default)]
    pub border_vertical_percent: Option<f32>,
    #[serde(default)]
    pub border_color: Option<String>,
    #[serde(default)]
    pub last_export_path: Option<String>,
    #[serde(default)]
    pub destination_type: Option<String>,
    #[serde(default)]
    pub destination_folder: Option<String>,
    #[serde(default)]
    pub subfolder: Option<String>,
    #[serde(default)]
    pub tiff_bit_depth: Option<u8>,
    #[serde(default)]
    pub color_space: Option<OutputColorSpace>,
    #[serde(default)]
    pub hdr: Option<bool>,
    #[serde(default)]
    pub hdr_headroom: Option<f32>,
    #[serde(default)]
    pub dpi: Option<u16>,
    #[serde(default)]
    pub preserve_timestamps: Option<bool>,
    #[serde(default)]
    pub on_conflict: Option<ConflictAction>,
}

pub fn default_export_presets() -> Vec<ExportPreset> {
    vec![
        ExportPreset {
            id: "default-hq".to_string(),
            name: "High Quality".to_string(),
            file_format: "jpeg".to_string(),
            jpeg_quality: 95,
            enable_resize: false,
            resize_mode: "longEdge".to_string(),
            resize_value: 2048,
            dont_enlarge: true,
            keep_metadata: true,
            strip_gps: false,
            filename_template: "{original_filename}".to_string(),
            enable_watermark: false,
            watermark_path: None,
            watermark_anchor: Some("bottomRight".to_string()),
            watermark_scale: 10.0,
            watermark_spacing: 5.0,
            watermark_offset_x: None,
            watermark_offset_y: None,
            watermark_opacity: 75.0,
            watermark_source: None,
            watermark_text: None,
            watermark_font: None,
            watermark_font_weight: None,
            watermark_color: None,
            export_masks: Some(false),
            export_original: Some(false),
            original_crop: Some(true),
            original_keep_exposure: Some(false),
            preserve_folders: Some(false),
            enable_pad: Some(false),
            pad_ratio_width: Some(1.0),
            pad_ratio_height: Some(1.0),
            pad_color: Some("#ffffff".to_string()),
            enable_border: Some(false),
            border_basis: Some("longEdge".to_string()),
            border_horizontal_percent: Some(2.0),
            border_vertical_percent: Some(2.0),
            border_color: Some("#ffffff".to_string()),
            last_export_path: None,
            destination_type: Some("customFolder".to_string()),
            destination_folder: None,
            subfolder: Some("".to_string()),
            tiff_bit_depth: Some(16),
            color_space: Some(OutputColorSpace::Srgb),
            hdr: Some(false),
            hdr_headroom: None,
            dpi: None,
            preserve_timestamps: Some(false),
            on_conflict: Some(ConflictAction::CreateUnique),
        },
        ExportPreset {
            id: "default-fast".to_string(),
            name: "Fast (Web)".to_string(),
            file_format: "jpeg".to_string(),
            jpeg_quality: 80,
            enable_resize: true,
            resize_mode: "width".to_string(),
            resize_value: 2048,
            dont_enlarge: true,
            keep_metadata: false,
            strip_gps: true,
            filename_template: "{original_filename}_web".to_string(),
            enable_watermark: false,
            watermark_path: None,
            watermark_anchor: Some("bottomRight".to_string()),
            watermark_scale: 10.0,
            watermark_spacing: 5.0,
            watermark_offset_x: None,
            watermark_offset_y: None,
            watermark_opacity: 75.0,
            watermark_source: None,
            watermark_text: None,
            watermark_font: None,
            watermark_font_weight: None,
            watermark_color: None,
            export_masks: Some(false),
            export_original: Some(false),
            original_crop: Some(true),
            original_keep_exposure: Some(false),
            preserve_folders: Some(false),
            enable_pad: Some(false),
            pad_ratio_width: Some(1.0),
            pad_ratio_height: Some(1.0),
            pad_color: Some("#ffffff".to_string()),
            enable_border: Some(false),
            border_basis: Some("longEdge".to_string()),
            border_horizontal_percent: Some(2.0),
            border_vertical_percent: Some(2.0),
            border_color: Some("#ffffff".to_string()),
            last_export_path: None,
            destination_type: Some("customFolder".to_string()),
            destination_folder: None,
            subfolder: Some("".to_string()),
            tiff_bit_depth: Some(16),
            color_space: Some(OutputColorSpace::Srgb),
            hdr: Some(false),
            hdr_headroom: None,
            dpi: None,
            preserve_timestamps: Some(false),
            on_conflict: Some(ConflictAction::CreateUnique),
        },
    ]
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct AdjustmentLayout {
    pub section_order: Vec<String>,
    pub hidden_sections: Vec<String>,
    pub open_sections: BTreeMap<String, bool>,
    pub tool_order: HashMap<String, Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hidden_tools: Option<Vec<String>>,
    pub collapsed_tools: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceState {
    pub left_panel_width: u32,
    pub right_panel_width: u32,
    pub left_top_height: u32,
    pub right_top_height: u32,
    pub panel_layout: HashMap<String, Vec<String>>,
    pub active_panels: HashMap<String, Option<String>>,
    pub panel_switcher_placement: HashMap<String, String>,
    #[serde(default = "default_filmstrip_columns")]
    pub filmstrip_columns: u32,
    #[serde(default)]
    pub filmstrip_show_file_info: bool,
}

fn default_filmstrip_columns() -> u32 {
    2
}

impl Default for WorkspaceState {
    fn default() -> Self {
        let mut panel_layout = HashMap::new();
        #[allow(unused)]
        let mut left_top = vec![
            "metadata".to_string(),
            "folderTree".to_string(),
            "export".to_string(),
        ];

        #[cfg(feature = "tethering")]
        left_top.push("tethering".to_string());

        panel_layout.insert("leftTop".to_string(), left_top);
        panel_layout.insert("leftBottom".to_string(), vec![]);

        panel_layout.insert(
            "rightTop".to_string(),
            vec![
                "adjustments".to_string(),
                "crop".to_string(),
                "masks".to_string(),
                "ai".to_string(),
                "presets".to_string(),
            ],
        );
        panel_layout.insert("rightBottom".to_string(), vec![]);

        let mut active_panels = HashMap::new();
        active_panels.insert("leftTop".to_string(), Some("folderTree".to_string()));
        active_panels.insert("leftBottom".to_string(), None);
        active_panels.insert("rightTop".to_string(), Some("adjustments".to_string()));
        active_panels.insert("rightBottom".to_string(), None);

        let mut panel_switcher_placement = HashMap::new();
        panel_switcher_placement.insert("leftTop".to_string(), "bottom".to_string());
        panel_switcher_placement.insert("leftBottom".to_string(), "bottom".to_string());
        panel_switcher_placement.insert("rightTop".to_string(), "right".to_string());
        panel_switcher_placement.insert("rightBottom".to_string(), "right".to_string());

        Self {
            left_panel_width: 320,
            right_panel_width: 320,
            left_top_height: 450,
            right_top_height: 450,
            panel_layout,
            active_panels,
            panel_switcher_placement,
            filmstrip_columns: default_filmstrip_columns(),
            filmstrip_show_file_info: false,
        }
    }
}

pub fn default_enable_baseline_exposure() -> bool {
    true
}

pub fn default_baseline_exposure() -> f32 {
    0.7
}

pub fn default_compensate_highlight_preservation() -> bool {
    true
}

pub fn default_ai_gpu_acceleration() -> bool {
    true
}

pub fn default_ai_cache_limit_gb() -> u32 {
    25
}

pub fn default_ai_maps_cache_limit_gb() -> u32 {
    4
}

pub fn default_ai_upscale_cache_limit_gb() -> u32 {
    25
}

pub fn default_ai_shake_reduction_cache_limit_gb() -> u32 {
    25
}

pub fn default_thumbnail_cache_limit_gb() -> u32 {
    10
}

pub fn default_video_cache_limit_gb() -> u32 {
    50
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct KeywordSet {
    pub name: String,
    pub keywords: Vec<Vec<String>>,
}

pub fn default_tagging_shortcuts_option() -> Option<Vec<String>> {
    Some(vec![
        "portrait".to_string(),
        "landscape".to_string(),
        "architecture".to_string(),
        "travel".to_string(),
        "street".to_string(),
        "family".to_string(),
        "nature".to_string(),
        "food".to_string(),
        "event".to_string(),
    ])
}

pub fn default_open_tree_sections() -> Vec<String> {
    vec!["current".to_string()]
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub last_root_path: Option<String>,
    #[serde(default)]
    pub root_folders: Vec<String>,
    #[serde(default)]
    pub pinned_folders: Vec<String>,
    pub editor_preview_resolution: Option<u32>,
    #[serde(default)]
    pub small_thumbnail_resolution: Option<u32>,
    #[serde(default)]
    pub medium_thumbnail_resolution: Option<u32>,
    #[serde(default)]
    pub enable_zoom_hifi: Option<bool>,
    #[serde(default)]
    pub use_full_dpi_rendering: Option<bool>,
    #[serde(default)]
    pub high_res_zoom_multiplier: Option<f32>,
    #[serde(default)]
    pub enable_live_previews: Option<bool>,
    #[serde(default)]
    pub live_preview_quality: Option<String>,
    pub sort_criteria: Option<SortCriteria>,
    pub filter_criteria: Option<FilterCriteria>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_filter: Option<Vec<String>>,
    pub theme: Option<String>,
    #[serde(default)]
    pub font_family: Option<String>,
    pub decorations: Option<bool>,
    #[serde(alias = "comfyuiAddress")]
    pub ai_connector_address: Option<String>,
    pub last_folder_state: Option<LastFolderState>,
    pub ui_visibility: Option<Value>,
    pub enable_ai_tagging: Option<bool>,
    pub tagging_thread_count: Option<u32>,
    #[serde(default = "default_tagging_shortcuts_option")]
    pub tagging_shortcuts: Option<Vec<String>>,
    #[serde(default)]
    pub custom_ai_tags: Option<Vec<String>>,
    #[serde(default)]
    pub keyword_sets: Vec<KeywordSet>,
    #[serde(default)]
    pub active_keyword_set: u32,
    pub thumbnail_size: Option<String>,
    pub thumbnail_aspect_ratio: Option<String>,
    pub ai_provider: Option<String>,
    #[serde(default = "default_ai_gpu_acceleration")]
    pub ai_gpu_acceleration: bool,
    #[serde(default)]
    pub ai_inpaint_mode: Option<String>,
    #[serde(default = "default_open_tree_sections")]
    pub open_tree_sections: Vec<String>,
    #[serde(default)]
    pub copy_paste_settings: CopyPasteSettings,
    #[serde(default)]
    pub raw_highlight_compression: Option<f32>,
    #[serde(default)]
    pub processing_backend: Option<String>,
    #[serde(default)]
    pub raw_decoding: Option<String>,
    #[serde(default)]
    pub linux_gpu_optimization: Option<bool>,
    #[serde(default)]
    pub linux_gpu_optimization_migrated_v1: Option<bool>,
    #[serde(default)]
    pub linux_wgpu_renderer_migrated_v1: Option<bool>,
    #[serde(default)]
    pub ai_cache_limits_migrated_v1: Option<bool>,
    #[serde(default)]
    pub keyword_sets_migrated_v1: Option<bool>,
    #[serde(default)]
    pub library_view_mode: Option<String>,
    #[serde(default = "default_export_presets")]
    pub export_presets: Vec<ExportPreset>,
    #[serde(default)]
    pub my_lenses: Option<Vec<MyLens>>,
    #[serde(default)]
    pub enable_folder_image_counts: Option<bool>,
    #[serde(default)]
    pub display_edit_icon: Option<bool>,
    #[serde(default)]
    pub enable_xmp_sync: Option<bool>,
    #[serde(default)]
    pub create_xmp_if_missing: Option<bool>,
    #[serde(default)]
    pub is_waveform_visible: Option<bool>,
    #[serde(default)]
    pub waveform_height: Option<u32>,
    #[serde(default)]
    pub active_waveform_channel: Option<String>,
    #[serde(default)]
    pub use_wgpu_renderer: Option<bool>,
    #[serde(default)]
    pub editor_neutral_grey_bg: Option<bool>,
    #[serde(default)]
    pub canvas_input_mode: Option<String>,
    #[serde(default)]
    pub compare_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub white_balance_mode: Option<String>,
    #[serde(default)]
    pub ui_scale: Option<f64>,
    #[serde(default)]
    pub zoom_speed_multiplier: Option<f32>,
    #[serde(default)]
    pub zoom_photo_to_pixel_click: Option<bool>,
    #[serde(default)]
    pub keybinds: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub speed_edit_adjustments: Option<Vec<String>>,
    #[serde(default)]
    pub thumbnail_worker_threads: Option<u32>,
    #[serde(default)]
    pub image_cache_size: Option<u32>,
    #[serde(default)]
    pub ai_cache_limit_gb: Option<u32>,
    #[serde(default)]
    pub thumbnail_cache_limit_gb: Option<u32>,
    #[serde(default)]
    pub ai_maps_cache_limit_gb: Option<u32>,
    #[serde(default)]
    pub ai_upscale_cache_limit_gb: Option<u32>,
    #[serde(default)]
    pub ai_shake_reduction_cache_limit_gb: Option<u32>,
    #[serde(default)]
    pub video_cache_limit_gb: Option<u32>,
    #[serde(default)]
    pub export_worker_threads: Option<u32>,
    #[serde(default)]
    pub export_memory_limit: Option<u32>,
    #[serde(default = "default_enable_baseline_exposure")]
    pub enable_baseline_exposure: bool,
    #[serde(default = "default_baseline_exposure")]
    pub baseline_exposure: f32,
    #[serde(default = "default_compensate_highlight_preservation")]
    pub compensate_highlight_preservation: bool,
    #[serde(default)]
    pub hdr_display: bool,
    #[serde(default)]
    pub gain_map_mode: GainMapMode,
    #[serde(default)]
    pub display_color_mode: DisplayColorMode,
    #[serde(default)]
    pub display_icc_profile: Option<String>,
    #[serde(default)]
    pub wide_gamut_preview: bool,
    #[serde(default)]
    pub tonemapper_override_enabled: Option<bool>,
    #[serde(default)]
    pub default_raw_tonemapper: Option<String>,
    #[serde(default)]
    pub default_non_raw_tonemapper: Option<String>,
    #[serde(default)]
    pub enable_focus_mode: Option<bool>,
    #[serde(default)]
    pub enable_tool_focus_mode: Option<bool>,
    #[serde(default)]
    pub hide_collapsed_panels: Option<bool>,
    #[serde(default)]
    pub check_for_updates: Option<bool>,
    #[serde(default)]
    pub folder_icons: Option<HashMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_album_id: Option<String>,
    #[serde(default)]
    pub raw_preprocessing_color_nr: Option<f32>,
    #[serde(default)]
    pub capture_sharpening: Option<f32>,
    #[serde(default)]
    pub apply_preprocessing_to_non_raws: Option<bool>,
    #[serde(default)]
    pub use_apple_raw9: Option<bool>,
    #[serde(default)]
    pub remove_hot_pixels: Option<bool>,
    #[serde(default)]
    pub exif_overlay: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub folder_tree_sort: Option<FolderTreeSort>,
    #[serde(default)]
    pub library_display_mode: Option<String>,
    #[serde(default)]
    pub culling_slots: Option<u32>,
    #[serde(default)]
    pub grouping: Option<String>,
    #[serde(default)]
    pub require_matching_exif: Option<bool>,
    #[serde(default)]
    pub group_edited_files: Option<bool>,
    #[serde(default, skip_serializing)] // legacy
    #[allow(dead_code)]
    pub group_associated_files: Option<bool>,
    #[serde(default, skip_serializing)] // legacy
    #[allow(dead_code)]
    pub group_preferred_type: Option<String>,
    #[serde(default)]
    pub always_decode_raw_thumbnails: Option<bool>,
    #[serde(default)]
    pub custom_aspect_ratios: Vec<CustomAspectRatio>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edit_in_apps: Vec<EditInApp>,
    #[serde(default)]
    pub adjustment_layout: AdjustmentLayout,
    #[serde(default)]
    pub workspace: WorkspaceState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_workspace: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_export: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_export_presets: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_media_pool: Option<Value>,
    #[serde(default)]
    pub immich: crate::integrations::immich::ImmichSettings,
    #[serde(default)]
    pub develop_defaults: crate::adjustments::develop_defaults::DevelopDefaultsSettings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slider_reset_target: Option<String>,
}

const UI_SCALE_MIN: f64 = 0.5;
const UI_SCALE_MAX: f64 = 2.0;

fn migrate_tagging_shortcuts(settings: &mut AppSettings) {
    let shortcuts: Vec<Vec<String>> = settings
        .tagging_shortcuts
        .iter()
        .flatten()
        .map(|shortcut| {
            shortcut
                .split('>')
                .map(str::trim)
                .filter(|segment| !segment.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .filter(|keyword| !keyword.is_empty())
        .collect();
    if shortcuts.is_empty() {
        return;
    }
    if settings.keyword_sets.is_empty() {
        settings.keyword_sets.push(KeywordSet::default());
    }
    let same = |a: &[String], b: &[String]| {
        a.len() == b.len()
            && a.iter()
                .zip(b)
                .all(|(x, y)| x.to_lowercase() == y.to_lowercase())
    };
    let keywords = &mut settings.keyword_sets[0].keywords;
    for shortcut in shortcuts {
        if keywords.iter().any(|existing| same(existing, &shortcut)) {
            continue;
        }
        match keywords.iter_mut().find(|existing| existing.is_empty()) {
            Some(slot) => *slot = shortcut,
            None => keywords.push(shortcut),
        }
    }
}

fn clamp_ui_scale(scale: f64) -> f64 {
    if scale.is_finite() {
        scale.clamp(UI_SCALE_MIN, UI_SCALE_MAX)
    } else {
        1.0
    }
}

fn set_window_zoom(window: &tauri::WebviewWindow, scale: f64) {
    if let Err(e) = window.set_zoom(scale) {
        log::warn!(
            "Failed to set UI scale on window '{}': {}",
            window.label(),
            e
        );
    }
}

#[cfg(not(target_os = "android"))]
pub fn apply_saved_ui_scale(window: &tauri::WebviewWindow, settings: &AppSettings) {
    let scale = clamp_ui_scale(settings.ui_scale.unwrap_or(1.0));
    if scale != 1.0 {
        set_window_zoom(window, scale);
    }
}

impl AppSettings {
    pub fn use_gain_maps(&self) -> bool {
        self.gain_map_mode != GainMapMode::Never
    }

    pub fn wgpu_renderer_enabled(&self) -> bool {
        cfg!(not(target_os = "android"))
            && wgpu_renderer_available()
            && self
                .use_wgpu_renderer
                .unwrap_or(cfg!(not(target_os = "linux")))
    }
}

pub fn wgpu_renderer_available() -> bool {
    wgpu_renderer_supported() && !crate::render::gpu::display::wgpu_display_failed()
}

#[cfg(target_os = "linux")]
pub fn wgpu_renderer_supported() -> bool {
    static SUPPORTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SUPPORTED.get_or_init(crate::platform::linux_graphics::is_wayland_session)
}

#[cfg(not(target_os = "linux"))]
pub fn wgpu_renderer_supported() -> bool {
    true
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            last_root_path: None,
            root_folders: Vec::new(),
            pinned_folders: Vec::new(),
            small_thumbnail_resolution: Some(480),
            medium_thumbnail_resolution: Some(1280),
            #[cfg(target_os = "android")]
            editor_preview_resolution: Some(1280),
            #[cfg(not(target_os = "android"))]
            editor_preview_resolution: Some(1920),
            enable_zoom_hifi: Some(true),
            use_full_dpi_rendering: Some(false),
            enable_live_previews: Some(true),
            live_preview_quality: Some("high".to_string()),
            sort_criteria: None,
            filter_criteria: None,
            library_filter: None,
            theme: Some("dark".to_string()),
            font_family: None,
            decorations: Some(false),
            ai_connector_address: None,
            last_folder_state: None,
            ui_visibility: None,
            enable_ai_tagging: Some(false),
            tagging_thread_count: Some(3),
            tagging_shortcuts: default_tagging_shortcuts_option(),
            custom_ai_tags: Some(Vec::new()),
            keyword_sets: Vec::new(),
            active_keyword_set: 0,
            #[cfg(target_os = "android")]
            thumbnail_size: Some("small".to_string()),
            #[cfg(not(target_os = "android"))]
            thumbnail_size: Some("medium".to_string()),
            thumbnail_aspect_ratio: Some("contain".to_string()),
            ai_provider: Some("cpu".to_string()),
            ai_gpu_acceleration: default_ai_gpu_acceleration(),
            ai_inpaint_mode: None,
            open_tree_sections: default_open_tree_sections(),
            copy_paste_settings: CopyPasteSettings::default(),
            raw_highlight_compression: Some(2.5),
            processing_backend: Some("auto".to_string()),
            raw_decoding: Some("auto".to_string()),
            linux_gpu_optimization: Some(false),
            linux_gpu_optimization_migrated_v1: Some(true),
            linux_wgpu_renderer_migrated_v1: Some(true),
            ai_cache_limits_migrated_v1: Some(true),
            keyword_sets_migrated_v1: None,
            library_view_mode: Some("flat".to_string()),
            export_presets: default_export_presets(),
            my_lenses: Some(Vec::new()),
            #[cfg(target_os = "android")]
            high_res_zoom_multiplier: Some(0.75),
            #[cfg(not(target_os = "android"))]
            high_res_zoom_multiplier: Some(1.0),
            enable_folder_image_counts: Some(false),
            display_edit_icon: Some(true),
            enable_xmp_sync: Some(true),
            create_xmp_if_missing: Some(false),
            is_waveform_visible: Some(false),
            waveform_height: Some(220),
            active_waveform_channel: Some("luma".to_string()),
            #[cfg(any(target_os = "linux", target_os = "android"))]
            use_wgpu_renderer: Some(false),
            #[cfg(not(any(target_os = "linux", target_os = "android")))]
            use_wgpu_renderer: Some(true),
            editor_neutral_grey_bg: Some(false),
            canvas_input_mode: Some("mouse".to_string()),
            compare_mode: None,
            white_balance_mode: None,
            ui_scale: Some(1.0),
            zoom_speed_multiplier: Some(1.0),
            zoom_photo_to_pixel_click: Some(false),
            keybinds: HashMap::new(),
            speed_edit_adjustments: None,
            #[cfg(target_os = "android")]
            thumbnail_worker_threads: Some(2),
            #[cfg(not(target_os = "android"))]
            thumbnail_worker_threads: Some(4),
            #[cfg(target_os = "android")]
            image_cache_size: Some(2),
            #[cfg(not(target_os = "android"))]
            image_cache_size: Some(5),
            ai_cache_limit_gb: Some(default_ai_cache_limit_gb()),
            thumbnail_cache_limit_gb: Some(default_thumbnail_cache_limit_gb()),
            ai_maps_cache_limit_gb: Some(default_ai_maps_cache_limit_gb()),
            ai_upscale_cache_limit_gb: Some(default_ai_upscale_cache_limit_gb()),
            ai_shake_reduction_cache_limit_gb: Some(default_ai_shake_reduction_cache_limit_gb()),
            video_cache_limit_gb: Some(default_video_cache_limit_gb()),
            export_worker_threads: None,
            export_memory_limit: None,
            enable_baseline_exposure: default_enable_baseline_exposure(),
            baseline_exposure: default_baseline_exposure(),
            compensate_highlight_preservation: default_compensate_highlight_preservation(),
            hdr_display: false,
            gain_map_mode: GainMapMode::default(),
            display_color_mode: DisplayColorMode::default(),
            display_icc_profile: None,
            wide_gamut_preview: false,
            tonemapper_override_enabled: Some(false),
            default_raw_tonemapper: Some("agx".to_string()),
            default_non_raw_tonemapper: Some("basic".to_string()),
            enable_focus_mode: Some(false),
            enable_tool_focus_mode: Some(false),
            hide_collapsed_panels: Some(false),
            check_for_updates: Some(true),
            folder_icons: Some(HashMap::new()),
            target_album_id: None,
            raw_preprocessing_color_nr: Some(0.5),
            capture_sharpening: Some(100.0),
            apply_preprocessing_to_non_raws: Some(false),
            use_apple_raw9: Some(false),
            remove_hot_pixels: Some(true),
            exif_overlay: Some("off".to_string()),
            language: Some("en".to_string()),
            folder_tree_sort: Some(FolderTreeSort::default()),
            library_display_mode: Some("grid".to_string()),
            culling_slots: Some(6),
            grouping: Some("off".to_string()),
            require_matching_exif: Some(false),
            group_edited_files: Some(true),
            group_associated_files: Some(false),
            group_preferred_type: Some("raw".to_string()),
            always_decode_raw_thumbnails: Some(false),
            custom_aspect_ratios: Vec::new(),
            edit_in_apps: Vec::new(),
            adjustment_layout: AdjustmentLayout::default(),
            workspace: WorkspaceState::default(),
            video_workspace: None,
            video_export: None,
            video_export_presets: None,
            video_media_pool: None,
            immich: crate::integrations::immich::ImmichSettings::default(),
            develop_defaults: Default::default(),
            slider_reset_target: None,
        }
    }
}

pub fn get_settings_path(app_handle: &AppHandle) -> Result<PathBuf, String> {
    let settings_dir = app_handle
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?;

    if !settings_dir.exists() {
        fs::create_dir_all(&settings_dir).map_err(|e| e.to_string())?;
    }

    Ok(settings_dir.join("settings.json"))
}

#[tauri::command]
pub fn is_tethering_supported() -> bool {
    cfg!(feature = "tethering")
}

static SETTINGS_CACHE: LazyLock<Mutex<Option<AppSettings>>> = LazyLock::new(|| Mutex::new(None));

fn settings_cache() -> std::sync::MutexGuard<'static, Option<AppSettings>> {
    SETTINGS_CACHE.lock().unwrap_or_else(|e| e.into_inner())
}

#[tauri::command]
pub fn is_wgpu_renderer_supported() -> bool {
    wgpu_renderer_available()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DisplayColorManagement {
    None,
    System,
    Profile,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayStatus {
    renderer_active: bool,
    hdr_supported: bool,
    hdr_active: bool,
    color_management: DisplayColorManagement,
    profile_name: Option<String>,
    preview_space: OutputColorSpace,
}

#[tauri::command]
pub async fn get_display_status(app_handle: AppHandle) -> DisplayStatus {
    use crate::render::gpu::display;

    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let renderer_active = settings.wgpu_renderer_enabled();
    let hdr_supported = cfg!(any(
        target_os = "windows",
        target_os = "macos",
        target_os = "linux"
    )) && renderer_active
        && display::main_display_supports_hdr(&app_handle);
    let mut status = DisplayStatus {
        renderer_active,
        hdr_supported,
        hdr_active: hdr_supported && display::main_window_is_hdr(&app_handle),
        color_management: DisplayColorManagement::None,
        profile_name: None,
        preview_space: OutputColorSpace::Srgb,
    };
    let state = app_handle.state::<AppState>();
    if renderer_active
        && let Some(context) = crate::render::gpu::context::current_gpu_context(&state)
    {
        display::refresh_displays(&app_handle, &context, &settings);
        let display = context.display.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(display) = display.as_ref() {
            status.preview_space = display.space();
            (status.color_management, status.profile_name) = match (display.hdr(), display.color())
            {
                (Some(_), _) | (None, MonitorColor::System(_)) => {
                    (DisplayColorManagement::System, None)
                }
                (None, MonitorColor::Profile(profile)) => {
                    (DisplayColorManagement::Profile, Some(profile.name.clone()))
                }
                (None, MonitorColor::Unmanaged) => (DisplayColorManagement::None, None),
            };
        }
    }
    status
}

#[tauri::command]
pub fn load_settings(app_handle: AppHandle) -> Result<AppSettings, String> {
    let cached = settings_cache().clone();
    let mut settings = match cached {
        Some(settings) => settings,
        None => {
            let settings = read_settings_from_disk(&app_handle)?;
            *settings_cache() = Some(settings.clone());
            settings
        }
    };
    if !wgpu_renderer_available() {
        settings.use_wgpu_renderer = Some(false);
    }
    crate::metadata::xmp::configure(&settings);
    Ok(settings)
}

const WATERMARK_INTEGER_FIELDS: [&str; 3] =
    ["watermarkScale", "watermarkSpacing", "watermarkOpacity"];

fn export_preset_objects(
    settings: &mut Value,
) -> impl Iterator<Item = &mut serde_json::Map<String, Value>> {
    settings
        .get_mut("exportPresets")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object_mut)
}

fn settings_to_disk_json(settings: &AppSettings) -> Result<String, String> {
    let json = serde_json::to_string(settings).map_err(|e| e.to_string())?;
    let mut value: Value = serde_json::from_str(&json).map_err(|e| e.to_string())?;
    for preset in export_preset_objects(&mut value) {
        for field in WATERMARK_INTEGER_FIELDS {
            let Some(exact) = preset.get(field).and_then(Value::as_f64) else {
                continue;
            };
            let whole = exact.round().max(0.0);
            preset.insert(field.to_string(), Value::from(whole as u32));
            if exact != whole {
                preset.insert(format!("{field}Exact"), Value::from(exact));
            }
        }
    }
    serde_json::to_string_pretty(&value).map_err(|e| e.to_string())
}

fn settings_from_disk_json(content: &str) -> AppSettings {
    let Ok(mut value) = serde_json::from_str::<Value>(content) else {
        return AppSettings::default();
    };
    for preset in export_preset_objects(&mut value) {
        for field in WATERMARK_INTEGER_FIELDS {
            if let Some(exact) = preset.remove(&format!("{field}Exact")) {
                preset.insert(field.to_string(), exact);
            }
        }
    }
    if let Ok(settings) = AppSettings::deserialize(&value) {
        return settings;
    }

    let (Value::Object(saved), Ok(Value::Object(mut merged))) =
        (value, serde_json::to_value(AppSettings::default()))
    else {
        return AppSettings::default();
    };
    for (key, entry) in saved {
        let fallback = merged.insert(key.clone(), entry);
        if AppSettings::deserialize(&Value::Object(merged.clone())).is_err() {
            log::warn!("Ignoring the unreadable setting {key}");
            match fallback {
                Some(fallback) => merged.insert(key, fallback),
                None => merged.remove(&key),
            };
        }
    }
    AppSettings::deserialize(&Value::Object(merged)).unwrap_or_default()
}

fn read_settings_from_disk(app_handle: &AppHandle) -> Result<AppSettings, String> {
    let path = get_settings_path(app_handle)?;

    let mut settings: AppSettings = if path.exists() {
        let content = fs::read_to_string(&path).map_err(|e| e.to_string())?;
        let content = content.trim_start_matches('\u{feff}');
        if serde_json::from_str::<Value>(content).is_err() {
            let broken = path.with_extension("json.broken");
            log::error!(
                "{} is not valid JSON, starting with default settings and keeping it as {}",
                path.display(),
                broken.display()
            );
            let _ = fs::copy(&path, &broken);
        }
        settings_from_disk_json(content)
    } else {
        AppSettings::default()
    };

    let all_current_keys = all_available_adjustments();
    let default_included = default_included_adjustments();
    let mut settings_modified = false;

    if settings.root_folders.is_empty()
        && let Some(last) = &settings.last_root_path
    {
        settings.root_folders.push(last.clone());
        settings_modified = true;
    }

    #[cfg(target_os = "linux")]
    if !settings.linux_gpu_optimization_migrated_v1.unwrap_or(false) {
        if settings.linux_gpu_optimization == Some(true) {
            settings.linux_gpu_optimization = Some(false);
        }
        settings.linux_gpu_optimization_migrated_v1 = Some(true);
        settings_modified = true;
    }

    #[cfg(target_os = "linux")]
    if !settings.linux_wgpu_renderer_migrated_v1.unwrap_or(false) {
        settings.use_wgpu_renderer = Some(false);
        settings.linux_wgpu_renderer_migrated_v1 = Some(true);
        settings_modified = true;
    }

    if !settings.ai_cache_limits_migrated_v1.unwrap_or(false) {
        for limit in [
            &mut settings.ai_cache_limit_gb,
            &mut settings.ai_upscale_cache_limit_gb,
        ] {
            if *limit == Some(10) {
                *limit = Some(25);
            }
        }
        settings.ai_cache_limits_migrated_v1 = Some(true);
        settings_modified = true;
    }

    if !settings.keyword_sets_migrated_v1.unwrap_or(false) {
        migrate_tagging_shortcuts(&mut settings);
        settings.keyword_sets_migrated_v1 = Some(true);
        settings_modified = true;
    }

    let is_first_migration = settings.copy_paste_settings.known_adjustments.is_empty();

    if is_first_migration {
        settings.copy_paste_settings.included_adjustments = default_included;
        settings.copy_paste_settings.known_adjustments = all_current_keys.clone();
        settings_modified = true;
    } else {
        let new_features: Vec<String> = all_current_keys
            .difference(&settings.copy_paste_settings.known_adjustments)
            .cloned()
            .collect();

        if !new_features.is_empty() {
            for feature in new_features {
                if default_included.contains(&feature) {
                    settings
                        .copy_paste_settings
                        .included_adjustments
                        .insert(feature.clone());
                }
                settings
                    .copy_paste_settings
                    .known_adjustments
                    .insert(feature);
            }
            settings_modified = true;
        }
    }

    if settings_modified && let Ok(json_string) = settings_to_disk_json(&settings) {
        let _ = crate::library::file_ops::write_file_atomic(&path, json_string.as_bytes());
    }

    Ok(settings)
}

#[tauri::command]
pub fn set_ui_scale(scale: f64, app_handle: AppHandle) {
    let scale = clamp_ui_scale(scale);
    for window in app_handle.webview_windows().values() {
        set_window_zoom(window, scale);
    }
    let _ = app_handle.emit("ui-scale-changed", scale);
}

#[tauri::command]
pub fn save_settings(mut settings: AppSettings, app_handle: AppHandle) -> Result<(), String> {
    let previous = load_settings(app_handle.clone()).ok();
    let previous_gpu_acceleration = previous
        .as_ref()
        .map(|previous| previous.ai_gpu_acceleration);
    if !wgpu_renderer_available()
        && let Some(stored) = settings_cache().as_ref()
    {
        settings.use_wgpu_renderer = stored.use_wgpu_renderer;
    }
    let path = get_settings_path(&app_handle)?;
    let json_string = settings_to_disk_json(&settings)?;
    crate::library::file_ops::write_file_atomic(&path, json_string.as_bytes())
        .map_err(|e| e.to_string())?;
    *settings_cache() = None;
    crate::metadata::xmp::configure(&settings);
    crate::catalog::index::set_edit_context(&settings);
    if previous
        .as_ref()
        .is_none_or(|previous| previous.root_folders != settings.root_folders)
    {
        std::thread::spawn(crate::catalog::folders::reload);
    }
    crate::integrations::immich::apply_settings(&settings.immich);
    crate::render::gpu::display::invalidate_displays();

    let state = app_handle.state::<AppState>();
    let cache_size = settings.image_cache_size.unwrap_or(5) as usize;
    state
        .decoded_image_cache
        .lock()
        .unwrap()
        .set_capacity(cache_size);
    crate::app::storage::apply_cache_limits(&settings);

    if previous_gpu_acceleration != Some(settings.ai_gpu_acceleration) {
        crate::ai::models::reset_ai_sessions(&state.ai_state);
    }
    crate::adjustments::develop_defaults::refresh(&app_handle);
    Ok(())
}

#[cfg(test)]
mod export_preset_tests {
    use super::{ExportPreset, default_export_presets};

    #[test]
    fn destination_folder_round_trips_with_export_presets() {
        let folder = r"C:\Photos\Export";
        let mut preset = default_export_presets().into_iter().next().unwrap();
        preset.destination_type = Some("selectedFolder".to_string());
        preset.destination_folder = Some(folder.to_string());

        let serialized = serde_json::to_value(&preset).unwrap();
        assert_eq!(serialized["destinationFolder"].as_str(), Some(folder));

        let restored: ExportPreset = serde_json::from_value(serialized).unwrap();
        assert_eq!(restored.destination_type.as_deref(), Some("selectedFolder"));
        assert_eq!(restored.destination_folder.as_deref(), Some(folder));
    }

    #[test]
    fn older_export_presets_default_destination_folder_to_none() {
        let mut serialized =
            serde_json::to_value(default_export_presets().into_iter().next().unwrap()).unwrap();
        serialized
            .as_object_mut()
            .unwrap()
            .remove("destinationFolder");

        let restored: ExportPreset = serde_json::from_value(serialized).unwrap();
        assert!(restored.destination_folder.is_none());
    }
}
