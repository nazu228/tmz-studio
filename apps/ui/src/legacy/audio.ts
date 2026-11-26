/**
 * Port of the original UI audio.js (verbatim logic).
 * Zero-asset, zero-latency procedural audio design.
 */
export class SoundEngine {
  ctx: AudioContext | null = null
  isMuted = localStorage.getItem('tmz_sound_muted') === 'true'

  constructor() {
    this.initAudioContext()
  }

  initAudioContext() {
    const AudioCtx = window.AudioContext ?? (window as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext
    if (AudioCtx && !this.ctx) {
      this.ctx = new AudioCtx()
    }
  }

  ensureContext() {
    if (!this.ctx) {
      this.initAudioContext()
    }
    if (this.ctx && this.ctx.state === 'suspended') {
      void this.ctx.resume()
    }
  }

  toggleMute() {
    this.isMuted = !this.isMuted
    localStorage.setItem('tmz_sound_muted', this.isMuted.toString())
    if (!this.isMuted) {
      this.playClick()
    }
    return this.isMuted
  }

  playClick() {
    if (this.isMuted) return
    this.ensureContext()
    if (!this.ctx) return

    const osc = this.ctx.createOscillator()
    const gain = this.ctx.createGain()

    osc.type = 'sine'
    osc.frequency.setValueAtTime(800, this.ctx.currentTime)
    osc.frequency.exponentialRampToValueAtTime(350, this.ctx.currentTime + 0.04)

    gain.gain.setValueAtTime(0.08, this.ctx.currentTime)
    gain.gain.exponentialRampToValueAtTime(0.001, this.ctx.currentTime + 0.04)

    osc.connect(gain)
    gain.connect(this.ctx.destination)

    osc.start()
    osc.stop(this.ctx.currentTime + 0.04)
  }

  playToggle() {
    if (this.isMuted) return
    this.ensureContext()
    if (!this.ctx) return

    const osc = this.ctx.createOscillator()
    const gain = this.ctx.createGain()

    osc.type = 'triangle'
    osc.frequency.setValueAtTime(260, this.ctx.currentTime)
    osc.frequency.exponentialRampToValueAtTime(140, this.ctx.currentTime + 0.08)

    gain.gain.setValueAtTime(0.12, this.ctx.currentTime)
    gain.gain.exponentialRampToValueAtTime(0.001, this.ctx.currentTime + 0.08)

    osc.connect(gain)
    gain.connect(this.ctx.destination)

    osc.start()
    osc.stop(this.ctx.currentTime + 0.08)
  }

  playWarning() {
    if (this.isMuted) return
    this.ensureContext()
    if (!this.ctx) return

    const osc = this.ctx.createOscillator()
    const gain = this.ctx.createGain()

    osc.type = 'sawtooth'
    osc.frequency.setValueAtTime(180, this.ctx.currentTime)
    osc.frequency.setValueAtTime(140, this.ctx.currentTime + 0.06)

    gain.gain.setValueAtTime(0.06, this.ctx.currentTime)
    gain.gain.exponentialRampToValueAtTime(0.001, this.ctx.currentTime + 0.12)

    osc.connect(gain)
    gain.connect(this.ctx.destination)

    osc.start()
    osc.stop(this.ctx.currentTime + 0.12)
  }

  playSuccess() {
    if (this.isMuted) return
    this.ensureContext()
    if (!this.ctx) return

    // F# Major Pentatonic Arpeggio (luxury tech feel)
    const notes = [369.99, 466.16, 554.37, 739.99] // F#4, A#4, C#5, F#5
    notes.forEach((freq, idx) => {
      const osc = this.ctx!.createOscillator()
      const gain = this.ctx!.createGain()
      const delay = idx * 0.07

      osc.type = 'sine'
      osc.frequency.setValueAtTime(freq, this.ctx!.currentTime + delay)

      gain.gain.setValueAtTime(0.001, this.ctx!.currentTime + delay)
      gain.gain.linearRampToValueAtTime(0.08, this.ctx!.currentTime + delay + 0.03)
      gain.gain.exponentialRampToValueAtTime(0.0001, this.ctx!.currentTime + delay + 0.6)

      osc.connect(gain)
      gain.connect(this.ctx!.destination)

      osc.start(this.ctx!.currentTime + delay)
      osc.stop(this.ctx!.currentTime + delay + 0.6)
    })
  }
}
