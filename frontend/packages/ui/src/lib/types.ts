export type WidgetKind =
  | "switch"
  | "dropdown"
  | "radio"
  | "spin"
  | "slider"
  | "text"
  | "multiline"
  | "path"
  | "package"
  | "packages"
  | "list"
  | "nixos-modules"
  | "hm-modules"
  | "color"
  | "submodule"
  | "horizontal-submodule"
  | "table-attrset"
  | "table-list"
  | "font"
  | "icon-theme"
  | "cursor-theme"
  | "theme"
  | "wallpaper"
  | "file"
  | "icon"
  | "keybinds"
  | "monitors"
  | "menu"
  | "plugins"
  | "bar"
  | "dock"
  | "grid-configuration"
  | "users"
  | "facter"
  | "docker"
  | "mounts"
  | "secureboot"
  | "server-modules"
  | "raw";

export type ControlDescriptor = {
  path: string;
  widget: WidgetKind;
  label: string;
  description?: string | null;
  choices?: string[] | null;
  min?: number | null;
  max?: number | null;
  step?: number | null;
  digits?: number | null;
  unit?: string | null;
  placeholder?: string | null;
  rows?: number | null;
  readonly?: boolean;
  advanced?: boolean;
  hidden?: boolean;
  group?: string | null;
  order?: number | null;
  groupOrder?: number | null;
  children?: ControlDescriptor[] | null;
  depth?: number | null;
  table?: TableDescriptor | null;
  manifestPath?: string | null;
  command?: string | null;
  origin?: string | null;
  visibleWhen?: {
    path: string;
    equals?: string | null;
    equalsAny?: string[];
    notEquals?: string | null;
  } | null;
};

export type TableRow = {
  key: string;
  label?: string | null;
  hidden?: boolean;
  visibleWhen?: {
    path: string;
    equals?: string | null;
    equalsAny?: string[];
    notEquals?: string | null;
  } | null;
  fields: Record<string, string | null>;
  rawExpressions?: Record<string, boolean>;
};

export type TableDescriptor = {
  list: boolean;
  columns: string[];
  columnTypes?: string[] | null;
  choices?: string[] | null;
  keyEditable: boolean;
  firstValueEditable: boolean;
  rows: TableRow[];
};

export type ControlValue = unknown;
export type ChangeHandler = (path: string, value: ControlValue) => void;

export type PreviewControl = ControlDescriptor & {
  value?: ControlValue;
  list?: unknown;
};

export type RenderPage = {
  member: string;
  content: string;
  controls?: PreviewControl[] | null;
};

export type RenderResult = {
  content?: string;
  controls?: PreviewControl[] | null;
  pages?: RenderPage[];
};
