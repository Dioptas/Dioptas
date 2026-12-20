// Generated from command_payload_schema.json; do not edit by hand.

export type FileOrder = "number" | "time";

export type TransferSource = "original" | "response";

export type ConfigurationTarget = "file" | "folder";

export type ConfigurationScope = "active" | "all";

export type ResponseDisposition = "applied" | "cancelled" | "deferred" | "failed";

export type DecisionKind = "hdf5_source" | "image_change" | "calibration_change";

export interface RequestedProducts {
  cake: boolean;
  rings?: boolean;
}

export interface NativeTransportMetadata {
  requested_products?: RequestedProducts;
  defer_integration?: boolean;
}

export interface PixelPayload {
  x: number;
  y: number;
  source?: string | null;
}

export interface PickPeakPayload {
  x: number;
  y: number;
  ring: number;
  automatic?: boolean;
  search_size?: number;
}

export interface ImageSourcePayload {
  dataset: string;
}

export interface FrameNavigationPayload {
  frame?: number;
  direction?: number;
  step?: number;
  mode?: FileOrder;
}

export interface TransferPayload {
  source?: TransferSource;
  path?: string | null;
  enabled?: boolean;
  reset?: boolean;
}

export interface FlatFieldPayload {
  path?: string | null;
  enabled?: boolean;
  reset?: boolean;
}

export interface ImageBackgroundPayload {
  path?: string | null;
  enabled?: boolean;
  use_current?: boolean;
  reset?: boolean;
  scale?: number;
  offset?: number;
  poisson?: boolean;
}

export interface CombinationPayload {
  patterns?: boolean;
  cakes?: boolean;
  factor?: number;
  outer_edge_trim?: number;
  match_factors?: boolean;
  match_method?: string;
  match_reference?: number;
  auto_match?: boolean;
  combine_group?: number | null;
  fixed_reference?: boolean;
  combine_group_index?: number;
}

export interface ConfigurationSelectPayload {
  index: number;
}

export interface ConfigurationRenamePayload {
  name: string;
}

export interface ConfigurationRemovePayload {
  index?: number;
}

export interface EmptyPayload {
}

export interface ConfigurationNavigationPayload {
  target: ConfigurationTarget;
  direction: number;
  step?: number;
  number_position?: number;
  mec?: boolean;
  scope?: ConfigurationScope;
  folder_number_position?: number;
  folder_filename_position?: number;
  folder_filename_step?: number;
}

export interface ProcessingWorkersPayload {
  workers?: number | null;
}

export interface CakeProfilePayload {
  two_theta: number;
  bins: number;
  shift: number;
  path?: string | null;
  directory?: string | null;
  suggested_name?: string | null;
}

export interface Hdf5CompanionPayload {
  directory?: string | null;
}

export interface IntegrationGlassurePatternsPayload {
  include_background?: boolean;
}

export interface LiveStreamConnectPayload {
  endpoint: string;
  protocol?: string;
  socket_type?: string;
  topic?: string;
  pulse_mode?: string;
  max_frames?: number;
  max_memory_mb?: number;
  selected_source?: string | null;
  discover_only?: boolean;
  config_sources?: Record<string, string>;
}

export interface LiveStreamDisconnectPayload {
  clear_buffer?: boolean;
}

export interface LiveStreamControlPayload {
  config_sources?: Record<string, string>;
  operation: string;
  source?: string | null;
  frame?: number;
  direction?: number;
  step?: number;
  frames?: number;
  configuration_index?: number;
  data_path?: string | null;
  enabled?: boolean;
  label?: string | null;
  run?: number | null;
  proposal?: number | null;
  used_frames?: number | null;
  basis?: string | null;
  defer_integration?: boolean;
  requested_products?: RequestedProducts;
}

export interface LiveStreamPollPayload {
  defer_integration?: boolean;
  skip_raw_image?: boolean;
  requested_products?: RequestedProducts;
}

export interface BatchGlassureProfilesPayload {
  start_index?: number;
  count?: number;
  indices?: number[];
  apply_batch_background?: boolean;
}

export interface NativePayloadContracts {
  pixel: PixelPayload;
  pick_peak: PickPeakPayload;
  select_image_source: ImageSourcePayload;
  integration_navigation: FrameNavigationPayload;
  integration_transfer: TransferPayload;
  integration_flat_field: FlatFieldPayload;
  integration_image_background: ImageBackgroundPayload;
  combination_settings: CombinationPayload;
  configuration_select: ConfigurationSelectPayload;
  configuration_navigation: ConfigurationNavigationPayload;
  processing_workers: ProcessingWorkersPayload;
  cake_profile: CakeProfilePayload;
  save_cake_profile: CakeProfilePayload;
  choose_hdf5_companion: Hdf5CompanionPayload;
  integration_glassure_patterns: IntegrationGlassurePatternsPayload;
  batch_glassure_profiles: BatchGlassureProfilesPayload;
  live_stream_connect: LiveStreamConnectPayload;
  live_stream_disconnect: LiveStreamDisconnectPayload;
  live_stream_control: LiveStreamControlPayload;
  live_stream_poll: LiveStreamPollPayload;
  configuration: (ConfigurationSelectPayload & { operation?: "select" }) | (EmptyPayload & { operation: "add" }) | (EmptyPayload & { operation: "duplicate" }) | (ConfigurationRenamePayload & { operation: "rename" }) | (ConfigurationRemovePayload & { operation: "remove" });
}

export type NativeCoveredCommand = keyof NativePayloadContracts;
