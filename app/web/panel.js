const aircraft = {
  A20N: 'ToLiss A320neo', B738: 'Boeing 737-800 (stock)', C172: 'Cessna 172 SP G1000',
  BE58: 'Beechcraft Baron 58', SR22: 'Cirrus SR22', SF50: 'Cirrus Vision Jet SF50',
  EVOT: 'Lancair Evolution', DR40: 'Aerobask Robin DR401'
}
const send = command => window.webkit.messageHandlers.deck.postMessage(command)
const panel = Vue.createApp({
  data: () => ({ aircraft, selected: 'auto', running: false, status: {} }),
  computed: {
    title() {
      const {page, profile, waiting, error} = this.status
      if (error) return 'Unable to start'
      if (!this.running) return 'Stopped'
      if (waiting) return 'No matching profile'
      if (!page) return this.selected === 'auto' ? 'Finding aircraft' : 'Starting…'
      const ap = {A20N: 'FCU', B738: 'MCP'}[profile] || 'Autopilot'
      const names = {pfi: 'Flight', index: 'Menu', ap, ap_setup: ap + ' setup', efis: 'EFIS',
        fms: 'FMS', ecam: 'ECAM', ecam_more: 'ECAM · More', switches_master: 'Switches'}
      return names[page] || page.replaceAll('_', ' ').replace(/^./, c => c.toUpperCase())
    },
    hint() {
      const s = this.status
      if (s.error) return s.error
      if (!this.running) return 'Press Start to connect.'
      if (s.waiting) return 'X-Plane reports ' + s.waiting + '. Choose a profile below.'
      if (!s.profile) return this.selected === 'auto' ? 'Load an aircraft in X-Plane or select a profile.' : aircraft[this.selected]
      if (s.aircraft && s.aircraft.split(' ')[0] !== s.profile) return 'Check profile. X-Plane reports ' + s.aircraft
      return s.aircraft || aircraft[s.profile]
    }
  },
  methods: {
    send,
    connected(key) { return this.status[key]?.startsWith('connected ') },
    connection(key) {
      if (!this.running) return 'Disconnected'
      if (this.connected(key)) return 'Connected'
      if (this.status[key]?.startsWith('reconnecting')) return 'Reconnecting'
      if (key === 'device') return this.status.device ? 'Waiting for USB' : 'Awaiting profile'
      return this.status.waiting ? 'Aircraft detected' : 'Searching'
    }
  }
}).mount('#app')
window.receive = data => Object.assign(panel, data)
document.getElementById("startup").remove()
send('ready')
