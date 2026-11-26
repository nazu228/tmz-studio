/**
 * GitHub release manifest (updates come from GitHub only; see docs/RELEASING.md).
 *
 * `latest.json` is served as a release asset at
 * https://github.com/nazu228/tmz-studio/releases/latest/download/latest.json
 * and keeps the legacy field names (app_version, release_notes, package) so
 * existing release tooling stays compatible. The legacy `database` section is
 * deliberately ignored: local data never syncs from the cloud.
 */

export interface ReleasePackage {
  filename: string
  url: string
  file_size?: number
  sha256?: string
}

export interface ReleaseManifest {
  appSlug: string
  appName: string
  appVersion: string
  releaseDate: string
  minSupportedVersion: string
  releaseNotes: string
  package: ReleasePackage | null
}

export function parseVersion(raw: string): number[] {
  return raw.trim().replace(/^v/i, '').split('.').map(part => parseInt(part, 10) || 0)
}

/** Numeric semver-ish comparison: '1.1.10' > '1.1.6', 'v2' > '1.9.9'. */
export function isNewerVersion(current: string, candidate: string): boolean {
  const a = parseVersion(current)
  const b = parseVersion(candidate)
  for (let i = 0; i < Math.max(a.length, b.length); i++) {
    const av = a[i] ?? 0
    const bv = b[i] ?? 0
    if (bv !== av) return bv > av
  }
  return false
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null
}

function str(value: unknown): string | null {
  return typeof value === 'string' && value.trim() !== '' ? value : null
}

export function parseReleaseManifest(data: unknown): ReleaseManifest | null {
  if (!isRecord(data)) return null
  const appVersion = str(data.app_version)
  if (!appVersion) return null
  const pkg = isRecord(data.package) ? data.package : null
  const releasePackage = pkg && str(pkg.url)
    ? {
        filename: str(pkg.filename) ?? '',
        url: str(pkg.url)!,
        file_size: typeof pkg.file_size === 'number' ? pkg.file_size : undefined,
        sha256: str(pkg.sha256) ?? undefined,
      }
    : null
  return {
    appSlug: str(data.app_slug) ?? 'chrysaor',
    appName: str(data.app_name) ?? 'TMZ Studio — Списание ТМЗ',
    appVersion,
    releaseDate: str(data.release_date) ?? '',
    minSupportedVersion: str(data.min_supported_version) ?? '',
    releaseNotes: str(data.release_notes) ?? '',
    package: releasePackage,
  }
}
