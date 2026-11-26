import { describe, expect, it } from 'vitest'
import { isNewerVersion, parseReleaseManifest } from './manifest'

describe('isNewerVersion', () => {
  it('detects a newer patch', () => {
    expect(isNewerVersion('1.1.6', '1.1.10')).toBe(true)
  })

  it('rejects the same version', () => {
    expect(isNewerVersion('1.1.6', '1.1.6')).toBe(false)
  })

  it('rejects an older version', () => {
    expect(isNewerVersion('1.2.0', '1.1.9')).toBe(false)
  })

  it('compares numerically, not lexicographically', () => {
    expect(isNewerVersion('1.1.9', '1.1.10')).toBe(true)
    expect(isNewerVersion('1.1.10', '1.1.9')).toBe(false)
  })

  it('tolerates the v prefix on either side', () => {
    expect(isNewerVersion('v1.1.6', 'v1.2.0')).toBe(true)
    expect(isNewerVersion('v1.1.6', '1.2.0')).toBe(true)
  })

  it('pads missing segments with zeros', () => {
    expect(isNewerVersion('1.9.9', '2')).toBe(true)
    expect(isNewerVersion('1', '1.0.0')).toBe(false)
  })
})

describe('parseReleaseManifest', () => {
  it('maps a legacy-shaped latest.json', () => {
    const manifest = parseReleaseManifest({
      app_slug: 'chrysaor',
      app_name: 'TMZ Studio — Списание ТМЗ',
      app_version: '1.2.0',
      release_date: '2026-12-01',
      min_supported_version: '1.0.0',
      release_notes: '### v1.2.0',
      package: {
        filename: 'chrysaor_v1.2.0.zip',
        url: 'https://github.com/nazu228/tmz-studio/releases/download/v1.2.0/chrysaor_v1.2.0.zip',
        file_size: 12345,
        sha256: 'abc',
      },
    })
    expect(manifest).not.toBeNull()
    expect(manifest!.appVersion).toBe('1.2.0')
    expect(manifest!.package!.filename).toBe('chrysaor_v1.2.0.zip')
  })

  it('fills defaults for optional fields', () => {
    const manifest = parseReleaseManifest({ app_version: '1.2.0' })
    expect(manifest).not.toBeNull()
    expect(manifest!.appName).toBe('TMZ Studio — Списание ТМЗ')
    expect(manifest!.package).toBeNull()
    expect(manifest!.releaseNotes).toBe('')
  })

  it('rejects garbage', () => {
    expect(parseReleaseManifest(null)).toBeNull()
    expect(parseReleaseManifest('nope')).toBeNull()
    expect(parseReleaseManifest({})).toBeNull()
    expect(parseReleaseManifest({ app_version: '   ' })).toBeNull()
    expect(parseReleaseManifest({ app_version: 1 })).toBeNull()
  })

  it('drops a package without a url', () => {
    const manifest = parseReleaseManifest({ app_version: '1.2.0', package: { filename: 'x.zip' } })
    expect(manifest).not.toBeNull()
    expect(manifest!.package).toBeNull()
  })
})
