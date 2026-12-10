export type MountExtra = { name: string; value: string };

export type MountRequirement =
  | "owner"
  | "driver"
  | "subvolume"
  | "trim"
  | "size"
  | "mode";

export type MountRow = {
  mountpoint: string;
  device: string | null;
  fsType: string | null;
  options: string[];
  optionsPresent: boolean;
  neededForBoot: boolean;
  extras: MountExtra[];
  uuid?: string | null;
  name?: string;
  canMigrate?: boolean;
  requirements?: MountRequirement[];
};

export type MountCandidate = {
  name: string;
  path: string;
  uuid: string | null;
  fstype: string;
  size: string | null;
  sizeLabel: string;
  model: string | null;
  mountpoint: string;
  device: string;
  requirements: MountRequirement[];
  defaultRow: MountRow;
};

export type OverviewPartition = {
  name: string;
  path: string;
  size: number | null;
  sizeLabel: string;
  fstype: string | null;
};

export type OverviewDisk = {
  name: string;
  path: string;
  size: number | null;
  sizeLabel: string;
  model: string | null;
  free: number;
  freeLabel: string;
  canModify: boolean;
  partitions: OverviewPartition[];
};

export const TMPFS_REQUIREMENTS: MountRequirement[] = ["size", "mode"];

export const REQUIREMENT_LABELS: Record<MountRequirement, string> = {
  owner: "an owner mapping (uid, gid, and umask or masks)",
  driver: "a driver",
  subvolume: "a subvolume (subvol= or subvolid=)",
  trim: "a trim policy",
  size: "a size",
  mode: "a mode",
};

export function managedOption(option: string): boolean {
  if (option === "x-systemd.automount") return true;
  const name = option.split("=")[0] ?? "";
  return [
    "nofail",
    "ro",
    "uid",
    "gid",
    "umask",
    "fmask",
    "dmask",
    "subvol",
    "subvolid",
    "size",
    "mode",
  ].includes(name);
}

export function permissionIndex(bits: number): number {
  if ((bits & 6) === 6) return 1;
  if ((bits & 4) === 4) return 2;
  return 3;
}

export function permissionsFromOptions(
  row: MountRow,
): [number, number, number] {
  const option = row.options.find((item) => item.startsWith("umask="));
  const mask = option ? Number.parseInt(option.slice("umask=".length), 8) : NaN;
  if (!Number.isFinite(mask)) return [0, 0, 0];
  const mode = 0o777 & ~mask;
  return [
    permissionIndex((mode >> 6) & 7),
    permissionIndex((mode >> 3) & 7),
    permissionIndex(mode & 7),
  ];
}

export function umaskFromPermissions(
  owner: number,
  group: number,
  others: number,
): string {
  const bits = (index: number) => (index === 1 ? 6 : index === 2 ? 4 : 0);
  const mode = (bits(owner) << 6) | (bits(group) << 3) | bits(others);
  return (0o777 & ~mode).toString(8).padStart(4, "0");
}

export function satisfied(
  requirement: MountRequirement,
  options: string[],
): boolean {
  const has = (prefix: string) =>
    options.some((option) => option.startsWith(prefix));
  switch (requirement) {
    case "driver":
    case "trim":
      return true;
    case "owner":
      return (
        has("uid=") && has("gid=") && (has("umask=") || has("fmask=") || has("dmask="))
      );
    case "subvolume":
      return has("subvol=") || has("subvolid=");
    case "size":
      return has("size=");
    case "mode":
      return has("mode=");
  }
}

export function missingRequirements(row: MountRow): MountRequirement[] {
  return (row.requirements ?? []).filter(
    (requirement) => !satisfied(requirement, row.options),
  );
}
