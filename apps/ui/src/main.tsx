import './styles/fonts.css'
import './styles/tokens.css'
import './styles/animations.css'
import './styles/main.css'
import './styles/components.css'
import './styles/autopilot.css'
import './styles/autopilot-panel.css'
import { createRoot } from 'react-dom/client'
import App from './App'

// NOTE: no StrictMode — the legacy behavior classes boot once and bind
// imperative listeners; double-invoked effects would duplicate them.
createRoot(document.getElementById('root')!).render(<App />)
