// lib/i18n/en.ts — English translations

export const en = {
  // Sidebar
  "sidebar.profiles": "Profiles",
  "sidebar.sessions": "Active Sessions",
  "sidebar.search": "Search profiles...",
  "sidebar.noProfiles": "No profiles yet.",
  "sidebar.noProfilesCta": "Click + to create one.",
  "sidebar.noResults": "No matches found",
  "sidebar.loading": "Loading...",
  "sidebar.newProfile": "New profile",
  "sidebar.connecting": "Connecting...",
  "sidebar.connect": "Connect",
  "sidebar.disconnect": "Disconnect",
  "sidebar.edit": "Edit",
  "sidebar.delete": "Delete",
  "sidebar.deleteConfirm": "Click again to confirm",
  "sidebar.deleteConfirmTitle": "Delete Profile",
  "sidebar.deleteConfirmMessage":
    "Are you sure you want to delete '{name}'? This action cannot be undone.",
  "sidebar.deleteConfirmActiveSession":
    "'{name}' has an active connection. Disconnect the session first before deleting.",
  "sidebar.deleteConfirmDelete": "Delete",
  "sidebar.deleteConfirmDisconnectDelete": "Disconnect & Delete",
  "sidebar.deleteConfirmDeleting": "Deleting...",
  "sidebar.export": "Export Profiles",
  "sidebar.import": "Import Profiles",
  "sidebar.newProfileShort": "New",
  "sidebar.exportSuccess": "Exported {count} profiles",
  "sidebar.importSuccess": "Imported {imported} profiles ({skipped} skipped)",
  "sidebar.importError": "Failed to import profiles",
  "sidebar.noProfilesToExport": "No profiles to export",
  "sidebar.exportDialog.title": "Export Profiles",
  "sidebar.exportDialog.subtitle": "Export your connection profiles to a file",
  "sidebar.exportDialog.includePasswords": "Include saved passwords",
  "sidebar.exportDialog.exportPassword": "Export Password",
  "sidebar.exportDialog.confirmPassword": "Confirm Password",
  "sidebar.exportDialog.exportPasswordHint":
    "This password will be needed to import on another device",
  "sidebar.exportDialog.passwordRequired": "Export password is required",
  "sidebar.exportDialog.passwordMismatch": "Passwords don't match",
  "sidebar.importPassword.title": "Encrypted Export",
  "sidebar.importPassword.message":
    "This export is encrypted. Enter the export password to import.",
  "sidebar.importPassword.wrongPassword": "Wrong export password",
  "sidebar.newSession": "New connection",
  "sidebar.collapse": "Collapse sidebar",
  "sidebar.expand": "Expand sidebar",

  // Session states
  "session.connected": "Connected",
  "session.connecting": "Connecting...",
  "session.authenticating": "Authenticating...",
  "session.disconnected": "Disconnected",
  "session.error": "Error",
  "session.disconnectedHint": "The connection to {host} was closed.",
  "session.reconnect": "Reconnect",
  "session.close": "Close session",

  // Connection dialog
  "connection.errorProfileNotFound": "Profile not found",
  "connection.errorUserNotFound": "User not found in profile",
  "connection.newTitle": "New Connection",
  "connection.editTitle": "Edit Profile",
  "connection.name": "Name",
  "connection.host": "Host",
  "connection.port": "Port",
  "connection.username": "Username",
  "connection.auth": "Authentication",
  "connection.password": "Password",
  "connection.publicKey": "Public Key",
  "connection.passwordPlaceholder": "Optional — will prompt on connect",
  "connection.rememberPassword": "Remember password",
  "connection.privateKeyPath": "Private Key Path",
  "connection.browse": "Browse…",
  "connection.browseKey": "Choose a private key file",
  "connection.save": "Save",
  "connection.saveConnect": "Save & Connect",
  "connection.cancel": "Cancel",
  "connection.test": "Test",
  "connection.testing": "Testing\u2026",
  "connection.sectionConnection": "Connection",
  "connection.environment": "Environment",
  "connection.envDevelopment": "Development",
  "connection.envStaging": "Staging",
  "connection.envProduction": "Production",
  "connection.sectionAuth": "Authentication",
  "connection.sectionOptions": "Options",
  "connection.sectionUsers": "Users",
  "connection.addUser": "Add User",
  "connection.removeUser": "Remove",
  "connection.defaultUser": "Default",
  "connection.userCount": "{count} users",
  "connection.atLeastOneUser": "At least one user is required",
  "connection.usernameRequired": "Username is required for each user",
  "connection.selectUser": "Select user",
  "connection.keyboardInteractive": "Keyboard Interactive",
  "connection.agent": "SSH Agent",
  "connection.agentHint": "Using SSH agent",
  "connection.keyboardInteractiveHint": "Server will prompt at connect",
  "connection.testUser": "Test connection",
  "connection.testingUser": "Testing\u2026",
  "connection.testSuccess": "Connection successful",
  "connection.testFailed": "Connection failed",
  "connection.testAuthFailed": "Credentials rejected",
  "connection.testUntrusted": "Host key not trusted",
  "connection.testMitm": "Host key changed or revoked",
  "connection.sectionStartup": "Startup Commands",
  "connection.startupPlaceholder": "One command per line — run after connect",
  "connection.keygen.hint": "Generate new key",
  "connection.nameRequired": "Name is required",
  "connection.hostRequired": "Host is required",
  "connection.portRange": "Port must be between 1 and 65535",
  "connection.keyPathRequired": "Private key path is required",
  "connection.authMethod": "Authentication method",
  "connection.jumpHostSection": "Bastion / Jump Host",
  "connection.jumpHostEnable": "Connect via Jump Host (ProxyJump)",
  "connection.jumpHostHint": "Routes connection through an intermediate bastion server (ssh -J)",
  "connection.jumpHostHost": "Bastion Host",
  "connection.jumpHostPort": "Bastion Port",
  "connection.jumpHostUser": "Bastion User",
  "connection.jumpHostAuthMethod": "Bastion Authentication",
  "connection.jumpHostPassword": "Bastion Password",
  "connection.jumpHostPasswordPlaceholder": "Optional — will prompt if empty",
  "connection.jumpHostKeyPath": "Bastion Private Key",
  "connection.jumpHostPassphrase": "Key Passphrase",
  "connection.jumpHostPassphrasePlaceholder": "Optional passphrase",
  "connection.jumpHostHostRequired": "Bastion host is required",
  "connection.jumpHostUserRequired": "Bastion username is required",
  "connection.jumpHostPortRange": "Bastion port must be between 1 and 65535",

  // Host key dialog
  "hostKey.unknownTitle": "New Host",
  "hostKey.changedTitle": "Host Key Changed",
  "hostKey.unknownMessage": "You're connecting to {host} for the first time.",
  "hostKey.changedWarning":
    "The host key for {host} has CHANGED since your last connection. This could indicate a man-in-the-middle attack.",
  "hostKey.changedAdvice":
    "If you did not expect this change, disconnect immediately and verify the server.",
  "hostKey.keyType": "Key type",
  "hostKey.fingerprint": "Fingerprint",
  "hostKey.oldFingerprint": "Previous",
  "hostKey.newFingerprint": "Current",
  "hostKey.host": "Host",
  "hostKey.details": "Connection Details",
  "hostKey.trustConnect": "Trust & Connect",
  "hostKey.connectWithoutSaving": "Connect without saving",
  "hostKey.acceptNewKey": "Accept New Key",
  "hostKey.disconnect": "Disconnect",
  "hostKey.keyTypeChangedTitle": "Key Algorithm Changed",
  "hostKey.keyTypeChangedWarning":
    "The host key for {host} has CHANGED and now uses a different algorithm. This can indicate a man-in-the-middle attack.",
  "hostKey.keyTypeChangedAdvice":
    "Do not accept unless you have verified the new fingerprint out-of-band with a trusted source. When in doubt, disconnect.",
  "hostKey.oldKeyType": "Previous algorithm",
  "hostKey.newKeyType": "Current algorithm",
  "hostKey.cancel": "Cancel",
  "hostKey.copied": "Copied!",

  // Auth prompt
  "auth.title": "Authentication Required",
  "auth.enterPassword": "Enter password for {user}",
  "auth.password": "Password",
  "auth.rememberKeychain": "Remember password",
  "auth.cancel": "Cancel",
  "auth.connect": "Connect",

  // Welcome / empty state (Lamplight launchpad)
  "welcome.title": "NexTerm",
  "welcome.connecting": "Connecting...",
  "welcome.message": "Select a profile to connect, or create a new one.",
  "welcome.headline": "Ready when you are",
  "welcome.subline": "Open a server to start a session.",
  "welcome.cta": "Connect to a server",
  "welcome.hint": "or press ⌘N",
  "welcome.recent": "Recent",
  "welcome.reconnect": "Reconnect",
  "welcome.connectingTo": "Connecting to {host}...",
  "welcome.cancelConnect": "Cancel",
  // Sidebar groups (derived, presentational only)
  "sidebar.group.production": "PRODUCTION",
  "sidebar.group.development": "DEVELOPMENT",
  "sidebar.group.certification": "CERTIFICATION",
  "sidebar.group.staging": "STAGING",
  "sidebar.group.other": "PROFILES",
  // Connection dialog — folder field
  "connection.folder": "Folder",
  "connection.folderPlaceholder": "e.g. Production",
  // Sidebar credentials label
  "sidebar.credentials": "{n} credentials",
  "sidebar.overflow": "More actions",
  "sidebar.moreActions": "More options",
  "sidebar.collapseGroup": "Collapse group",
  "sidebar.expandGroup": "Expand group",
  "sidebar.groupDragHint": "sortable group, drag to reorder",

  // Side panel
  "panel.sftp": "Files",
  "panel.tunnels": "Tunnels",
  "panel.history": "History",
  "panel.monitoring": "Monitoring",
  "panel.close": "Close panel",
  "panel.region": "Session panel",
  "panel.sections": "Panel sections",
  "panel.group.workspace": "Workspace",
  "panel.group.session": "Session",
  "panel.group.observability": "Observability",
  "panel.group.infrastructure": "Infrastructure",

  // Monitoring panel
  "monitoring.title": "System Monitor",
  "monitoring.cpu": "CPU",
  "monitoring.ram": "RAM",
  "monitoring.disk": "Disk",
  "monitoring.net.rx": "Net RX",
  "monitoring.net.tx": "Net TX",
  "monitoring.processes": "Processes",
  "monitoring.unsupported":
    "Monitoring is not available on this host (requires Linux /proc)",
  "monitoring.loading": "Starting monitor...",
  "monitoring.col.pid": "PID",
  "monitoring.col.user": "User",
  "monitoring.col.cpu": "CPU%",
  "monitoring.col.mem": "MEM%",
  "monitoring.col.name": "Name",
  "monitoring.kill.arm": "Kill",
  "monitoring.kill.confirm": "Confirm Kill",
  "monitoring.kill.cancel": "Cancel",
  "monitoring.kill.pid": "PID",
  "monitoring.firstTick": "—",

  // Command history panel
  "history.empty": "No commands recorded yet",
  "history.captureOff": "Command capture is disabled",
  "history.enableCapture": "Enable capture to start recording commands",
  "history.filter": "Filter commands...",
  "history.filterByHost": "Filter to current host",
  "history.copy": "Copy",
  "history.insert": "Insert",
  "history.execute": "Execute",
  "history.delete": "Delete command",
  "history.clearAll": "Clear all",
  "history.clearAllConfirmTitle": "Clear command history?",
  "history.clearAllConfirmMessage":
    "This permanently deletes every recorded command. This action cannot be undone.",
  "history.clearAllConfirm": "Clear history",
  "history.clearAllCancel": "Cancel",
  "history.captureToggleLabel": "Capture commands",
  "history.noticeTitle": "Privacy notice",
  "history.noticeMessage":
    "Command history captures everything you type. Passwords entered at prompts may be recorded. You can disable capture or clear history at any time.",
  "history.noticeDismiss": "Got it",

  // View toggle
  "view.label": "Session view",
  "terminal.moreActions": "Terminal actions",
  "view.terminal": "Terminal",
  "view.files": "Files",
  "view.editor": "Editor",

  // In-app file editor
  "editor.save": "Save",
  "editor.saved": "Saved",
  "editor.saving": "Saving...",
  "editor.unsaved": "Unsaved changes",
  "editor.empty": "Open a file from Files to edit it",
  "editor.binaryHint":
    'Binary files cannot be edited in the app. Use "Open with System App" instead.',
  "editor.close": "Close editor",
  "editor.tabClose": "Close tab",

  // Terminal
  "terminal.newTab": "New terminal",
  "terminal.closeTab": "Close terminal",
  "terminal.renameTab": "Rename terminal",
  "terminal.connected": "Connected",
  "terminal.copyHost": "Copy user@host",
  "terminal.copied": "Copied",
  "terminal.clearTerminal": "Clear terminal",
  "terminal.exportLog": "Export terminal log",
  "terminal.exportLogSuccess": "Terminal log exported successfully",
  "terminal.exportLogError": "Failed to export terminal log",
  "terminal.exportLogEmpty": "Terminal buffer is empty",
  "terminal.exportLogCopied": "Terminal buffer copied to clipboard",
  "terminal.startRecording": "Record session (.cast)",
  "terminal.stopRecording": "Stop recording (.cast)",
  "terminal.recordingStarted": "Session recording started (.cast)",
  "terminal.recordingSaved": "Session recording saved (.cast)",
  "terminal.recordingError": "Failed to save session recording",
  "terminal.envDevelopment": "Development environment",
  "terminal.envStaging": "Staging environment",
  "terminal.envProduction": "Production environment",
  "terminal.noTerminal": "No terminal open. Click + to create one.",
  "terminal.splitHorizontal": "Split pane horizontally",
  "terminal.splitVertical": "Split pane vertically",
  "terminal.closePane": "Close pane",
  "terminal.broadcastToggle": "Broadcast",
  "terminal.broadcastToggleOn": "Broadcast ON",
  "terminal.broadcastToggleOff": "Broadcast OFF",
  "terminal.broadcastBanner": "Broadcast ON — keystrokes sent to all panes",
  "terminal.broadcastAriaOn": "Disable input broadcast",
  "terminal.broadcastAriaOff": "Enable input broadcast",

  // Terminal a11y
  "terminal.ariaLabel": "Terminal",
  "terminal.status.disconnected": "Terminal disconnected",
  "terminal.status.connecting": "Connecting to terminal",
  "terminal.status.authenticating": "Authenticating terminal session",
  "terminal.status.connected": "Terminal connected",
  "terminal.status.error": "Terminal connection error",

  // Terminal find-bar
  "terminal.find.placeholder": "Search in terminal...",
  "terminal.find.matchCount": "{current} of {total}",
  "terminal.find.noMatches": "No matches",
  "terminal.find.prevMatch": "Previous match (Shift+Enter)",
  "terminal.find.nextMatch": "Next match (Enter)",
  "terminal.find.closeSearch": "Close search (Escape)",
  "terminal.find.caseToggle": "Case sensitive",

  // Terminal paste guard (pastejacking protection)
  "terminal.paste.confirmTitle": "Paste multiple lines?",
  "terminal.paste.confirmMessage":
    "This paste contains {count} lines and will run as separate commands. Paste only if you trust the source.",
  "terminal.paste.cancel": "Cancel",
  "terminal.paste.confirm": "Paste anyway",
  "terminal.paste.dangerousProdTitle": "Dangerous command in production!",
  "terminal.paste.dangerousProdMessage":
    "This paste contains a potentially destructive command on a PRODUCTION server. Are you sure you want to execute it?",

  // SFTP toolbar
  "sftp.upload": "Upload",
  "sftp.download": "Download",
  "sftp.refresh": "Refresh",
  "sftp.newFolder": "Folder",
  "sftp.uploadTitle": "Upload selected local files to remote",
  "sftp.downloadTitle": "Download selected remote files to local",
  "sftp.refreshTitle": "Refresh both panes",
  "sftp.newFolderTitle": "New folder on remote",

  // SFTP navigation
  "sftp.goBack": "Go back",
  "sftp.goForward": "Go forward",
  "sftp.goHome": "Go to home directory",
  "sftp.navigateTo": "Navigate to path",

  // SFTP pane
  "sftp.local": "Local",
  "sftp.remote": "Remote",
  "sftp.goUp": "Go up",
  "sftp.searchRecursive": "Search files recursively...",
  "sftp.filterByName": "Filter by name...",
  "sftp.filter": "Filter",
  "sftp.search": "Search",
  "sftp.clearSearch": "Clear search",
  "sftp.searching": "Searching...",
  "sftp.noFilterMatch": "No files match filter",
  "sftp.noSearchResults": "No results found",
  "sftp.emptyDir": "Empty directory",

  // SFTP column headers
  "sftp.colName": "Name",
  "sftp.colSize": "Size",
  "sftp.colModified": "Modified",
  "sftp.colPerms": "Perms",
  "sftp.retry": "Retry",

  // SFTP init states
  "sftp.initFailed": "Failed to initialize SFTP",
  "sftp.initializing": "Initializing SFTP...",

  // SFTP dialogs
  "sftp.newFolderTitle2": "New Folder",
  "sftp.newFolderSubtitle": "Create a new directory on the remote server",
  "sftp.folderName": "Folder name",
  "sftp.create": "Create",
  "sftp.renameTitle": "Rename",
  "sftp.renameSubtitle": "Enter the new name for this item",
  "sftp.newName": "New name",
  "sftp.rename": "Rename",
  "sftp.deleteTitle": "Delete",
  "sftp.deleteDir": 'Delete directory "{name}" and all its contents?',
  "sftp.deleteFile": 'Delete "{name}"?',
  "sftp.deleteRecursiveWarning":
    "This will recursively delete all files and subdirectories.",
  "sftp.largeFileTitle": "Large File",
  "sftp.largeFileMessage":
    "This file is {size}. Loading large files may take a moment and use significant memory.",
  "sftp.openAnyway": "Open Anyway",
  "sftp.openExternal": "Open with System App",
  "sftp.openWith": "Open With...",
  "sftp.downloading": "Downloading to open...",
  "sftp.downloadingProgress": "Downloading {name}...",
  "sftp.savingAs": "Saving {name}...",
  "sftp.chooseApp": "Choose application",
  "sftp.remoteEdit.title": "Save changes to server",
  "sftp.remoteEdit.message":
    'The file "{name}" was saved locally. Upload those changes back to the server?',
  "sftp.remoteEdit.closeMessage":
    "There are pending remote file changes. Upload them before closing?",
  "sftp.remoteEdit.upload": "Upload changes",
  "sftp.remoteEdit.discard": "Discard",
  "sftp.remoteEdit.cancel": "Cancel",
  "sftp.remoteEdit.uploading": "Uploading {name}...",

  // SFTP drag & drop (PR2)
  "sftp.dropToUpload": "Drop files here to upload",
  "sftp.uploadError": "Failed to upload {name}",
  "sftp.downloadError": "Failed to download {name}",

  // Context menu
  "ctx.open": "Open",
  "ctx.upload": "Upload \u2B06",
  "ctx.download": "Download \u2B07",
  "ctx.rename": "Rename...",
  "ctx.delete": "Delete",
  "ctx.copyPath": "Copy Path",
  "ctx.newFolder": "New Folder...",
  "ctx.openExternal": "Open with System App",
  "ctx.openWith": "Open With...",
  "ctx.saveAsAndOpen": "Save As & Open...",
  "ctx.refresh": "Refresh",

  // File viewer
  "viewer.loading": "Loading file...",
  "viewer.copyAll": "Copy All",
  "viewer.copied": "Copied!",
  "viewer.loadFull": "Load Full File",
  "viewer.truncatedBanner": "Showing first {lines} lines (file may have more).",
  "viewer.binary": "Binary file — cannot preview",
  "viewer.tooLarge": "File too large ({size}) — download to view",
  "viewer.searchPlaceholder": "Search...",
  "viewer.matchCount": "{current} of {total} matches",
  "viewer.noMatches": "No matches",
  "viewer.prevMatch": "Previous match (Shift+Enter)",
  "viewer.nextMatch": "Next match (Enter)",
  "viewer.closeSearch": "Close search (Escape)",

  // Tunnels
  "tunnel.title": "Port Forwarding",
  "tunnel.addTunnel": "+ Add Tunnel",
  "tunnel.refreshTitle": "Refresh tunnel list",
  "tunnel.loading": "Loading tunnels...",
  "tunnel.empty": "No tunnels configured",
  "tunnel.emptyHint":
    "Create a local (-L) or remote (-R) port forward to tunnel connections through this SSH session.",
  "tunnel.localForward": "Local Forward (-L)",
  "tunnel.remoteForward": "Remote Forward (-R)",
  "tunnel.dynamicForward": "Dynamic Forward (-D / SOCKS5)",
  "tunnel.localShort": "Local Forward",
  "tunnel.remoteShort": "Remote Forward",
  "tunnel.dynamicShort": "SOCKS5 Proxy",
  "tunnel.start": "Start",
  "tunnel.stop": "Stop",
  "tunnel.startTitle": "Start tunnel",
  "tunnel.stopTitle": "Stop tunnel",
  "tunnel.deleteTitle": "Delete tunnel",

  // Tunnel form
  "tunnelForm.title": "Add Tunnel",
  "tunnelForm.typeLabel": "Type",
  "tunnelForm.labelField": "Label (optional)",
  "tunnelForm.labelPlaceholder": "e.g., Database tunnel",
  "tunnelForm.listenLocal": "Listen (local)",
  "tunnelForm.listenRemote": "Listen (remote)",
  "tunnelForm.listenDynamic": "Listen (SOCKS5 proxy)",
  "tunnelForm.destRemote": "Destination (remote)",
  "tunnelForm.destLocal": "Destination (local)",
  "tunnelForm.descLocal":
    "Forward connections from a local port through the SSH tunnel to a remote destination.",
  "tunnelForm.descRemote":
    "Request the server to listen on a port and forward connections back through the tunnel.",
  "tunnelForm.descDynamic":
    "Start a local SOCKS5 proxy. Each connection is forwarded through the SSH session to its target host. Bind to 127.0.0.1 to restrict access to this machine.",
  "tunnelForm.host": "Host",
  "tunnelForm.port": "Port",
  "tunnelForm.sshEquiv": "SSH equivalent:",
  "tunnelForm.cancel": "Cancel",
  "tunnelForm.submit": "Add Tunnel",

  // Transfer overlay
  "transfer.title": "Transfers",
  "transfer.clear": "Clear",
  "transfer.clearCompleted": "Clear completed",
  "transfer.cancel": "Cancel transfer",
  "transfer.remove": "Remove from list",

  // Theme picker
  "theme.picker": "Select theme",

  // Status bar
  "status.connection": "{count} connection",
  "status.connections": "{count} connections",
  "status.terminal": "{count} terminal",
  "status.terminals": "{count} terminals",

  // Settings / Language
  "settings.language": "Language",
  "settings.en": "EN",
  "settings.es": "ES",

  // Settings dialog
  "settings.title": "Settings",
  "settings.open": "Settings",
  "settings.theme": "Theme",
  "settings.themeHint": "Applies to the interface and to every open terminal.",
  "settings.themeLabel": "Color theme",
  "settings.languageHint": "Interface language. Saved on this device.",
  "settings.fontSize": "Terminal font size",
  "settings.fontSizeHint": "Affects every open terminal.",
  "settings.fontSizeValue": "{size} px",
  "settings.fontSizeIncrease": "Increase font size",
  "settings.fontSizeDecrease": "Decrease font size",
  "settings.fontSizeReset": "Reset",
  "settings.mouse": "Terminal mouse",
  "settings.mouseHint": "Applies to every open terminal.",
  "settings.copyOnSelect": "Copy on select",
  "settings.copyOnSelectHint":
    "Selecting text with the mouse copies it to the clipboard.",
  "settings.rightClickPaste": "Right-click paste",
  "settings.rightClickPasteHint":
    "Right-clicking pastes the clipboard instead of opening the context menu.",
  "settings.autoLock": "Password manager auto-lock",
  "settings.autoLockHint":
    "Configured from the password manager, which must be unlocked to change it.",
  "settings.autoLockCurrent": "Locks after {minutes} min of inactivity",
  "settings.autoLockUnavailable":
    "Unlock the password manager to see this setting.",

  // Vault
  "vault.createMessage": "Create a master password to secure your credentials",
  "vault.enterPassword": "Enter your master password to unlock",
  "vault.masterPassword": "Master Password",
  "vault.newPassword": "Master Password",
  "vault.confirmPassword": "Confirm Password",
  "vault.enterPasswordPlaceholder": "Enter master password",
  "vault.newPasswordPlaceholder": "Choose a master password",
  "vault.confirmPlaceholder": "Re-enter password",
  "vault.unlock": "Unlock",
  "vault.create": "Create Vault",
  "vault.passwordRequired": "Password is required",
  "vault.passwordTooShort": "Use at least {min} characters",
  "vault.passwordMismatch": "Passwords don't match",
  "vault.wrongPassword": "Wrong master password",
  "vault.forgotPassword": "Forgot your password?",
  "vault.reset.title": "Reset Vault",
  "vault.reset.warning":
    "If you reset the vault, ALL saved passwords will be permanently deleted. Your connection profiles will be kept, but you'll need to re-enter passwords for each one.",
  "vault.reset.irreversible": "This action cannot be undone.",
  "vault.reset.confirm": "Reset Vault",
  "vault.reset.success": "Vault has been reset. Create a new master password.",
  "vault.strength.label": "Password strength",
  "vault.strength.weak": "Weak",
  "vault.strength.fair": "Fair",
  "vault.strength.strong": "Strong",
  "vault.revealPassword": "Show password",
  "vault.hidePassword": "Hide password",
  "vault.capsLockOn": "Caps Lock is on",
  "vault.storeCredentialFailed":
    "Could not save the password to the vault. It was not stored.",

  // About dialog
  "about.button": "About NexTerm",
  "about.title": "About NexTerm",
  "about.description":
    "A cross-platform SSH client with terminal, SFTP, tunneling, and more.",
  "about.version": "Version {version}",
  "about.viewOnGitHub": "View project on GitHub",
  "about.checkUpdates": "Check for updates",
  "about.checking": "Checking...",
  "about.upToDate": "You're up to date",

  // Update
  "update.available": "Update Available",
  "update.newVersion": "Version {version} is available",
  "update.releaseNotes": "Release Notes",
  "update.updateNow": "Update Now",
  "update.later": "Later",
  "update.downloading": "Downloading update...",
  "update.installing": "Installing update...",
  "update.progress": "{percentage}% ({downloaded} / {total})",
  "update.error": "Update failed",
  "update.retry": "Retry",
  "update.critical": "Critical Update Required",
  "update.criticalMessage":
    "A critical security update must be installed before continuing",
  "update.statusBadge": "Update available",

  // Onboarding Tour
  "tour.welcome.title": "Welcome to NexTerm",
  "tour.welcome.description":
    "Your SSH terminal client. Let's take a quick tour of the interface.",
  "tour.profiles.title": "Connection Profiles",
  "tour.profiles.description":
    "Your saved servers appear here. Each profile can have multiple users with different credentials.",
  "tour.newProfile.title": "Create a Profile",
  "tour.newProfile.description":
    "Click here to add a new server. You can configure host, port, and multiple users.",
  "tour.importExport.title": "Import & Export",
  "tour.importExport.description":
    "Backup your profiles or import them from another device.",
  "tour.search.title": "Quick Search",
  "tour.search.description":
    "Type to filter profiles by name, host, or username.",
  "tour.workspace.title": "Your Workspace",
  "tour.workspace.description":
    "Once connected, your terminal, SFTP browser, and tunnels appear here.",
  "tour.statusBar.title": "Status Bar",
  "tour.statusBar.description":
    "Shows active connections and language settings. Click '?' anytime to replay this tour.",
  "tour.next": "Next",
  "tour.back": "Back",
  "tour.skip": "Skip",
  "tour.done": "Done",
  "tour.stepOf": "{current} of {total}",
  "tour.helpButton": "Tour",

  // Startup commands preview dialog
  "startup.title": "Run startup commands?",
  "startup.subtitle":
    "These commands will run in the new session. Review before running.",
  "startup.run": "Run",
  "startup.cancel": "Skip",

  // MFA / keyboard-interactive challenge dialog
  "mfa.title": "Authentication Required",
  "mfa.submit": "Submit",
  "mfa.cancel": "Cancel",

  // Snippets
  "snippets.pickerTitle": "Snippets",
  "snippets.manage": "Manage",
  "snippets.searchPlaceholder": "Search snippets...",
  "snippets.empty": "No snippets yet. Click Manage to add one.",
  "snippets.fillVariables": "Fill in variables",
  "snippets.preview": "Preview",
  "snippets.insert": "Insert",
  "snippets.execute": "Execute",
  "snippets.managerTitle": "Manage Snippets",
  "snippets.addSnippet": "Add Snippet",
  "snippets.editSnippet": "Edit Snippet",
  "snippets.name": "Name",
  "snippets.template": "Template",
  "snippets.folder": "Folder (optional)",
  "snippets.favorite": "Favorite",
  "snippets.save": "Save",
  "snippets.cancel": "Cancel",
  "snippets.delete": "Delete",
  "snippets.deleteConfirm": "Delete this snippet?",
  "snippets.namePlaceholder": "e.g. List files",
  "snippets.templatePlaceholder": "e.g. ls -la {{path:text:.}}",
  "snippets.noSnippets": "No snippets yet.",
  "snippets.openSnippets": "Open snippets",

  // SFTP conflict resolution
  "sftp.conflict.title": "File Already Exists",
  "sftp.conflict.subtitle":
    "A file with this name already exists at the destination.",
  "sftp.conflict.fileName": "File",
  "sftp.conflict.existingSize": "Existing size",
  "sftp.conflict.incomingSize": "Incoming size",
  "sftp.conflict.existingModified": "Last modified",
  "sftp.conflict.skip": "Skip",
  "sftp.conflict.skipAll": "Skip All",
  "sftp.conflict.overwrite": "Overwrite",
  "sftp.conflict.overwriteAll": "Overwrite All",

  // General
  "general.ok": "OK",
  "general.cancel": "Cancel",
  "general.save": "Save",
  "general.close": "Close",
  "general.error": "Error",
  "general.loading": "Loading...",

  // SSH key generation dialog
  "keygen.title": "Generate SSH Key",
  "keygen.algorithm": "Algorithm",
  "keygen.comment": "Comment",
  "keygen.commentPlaceholder": "user@hostname",
  "keygen.passphrase": "Passphrase",
  "keygen.passphrasePlaceholder": "Optional — leave blank for no passphrase",
  "keygen.filename": "Filename",
  "keygen.filenamePlaceholder": "e.g. id_ed25519",
  "keygen.generate": "Generate",
  "keygen.generating": "Generating…",
  "keygen.cancel": "Cancel",
  "keygen.publicKeyLabel":
    "Public key — add this to your server's ~/.ssh/authorized_keys",
  "keygen.copyPublicKey": "Copy",
  "keygen.copied": "Copied!",
  "keygen.useThisKey": "Use this key",
  "keygen.done": "Done",
  "keygen.errorAlreadyExists": "Key already exists",
  "keygen.hint": "Generate new key",

  // Side panel — docker section
  "panel.docker": "Docker",

  // Docker panel
  "docker.unavailable":
    "Docker is not available on this host (not installed or permission denied)",
  "docker.loading": "Loading containers...",
  "docker.empty": "No containers found",
  "docker.refresh": "Refresh",
  "docker.col.name": "Name",
  "docker.col.image": "Image",
  "docker.col.state": "State",
  "docker.col.status": "Status",
  "docker.col.ports": "Ports",
  "docker.col.actions": "Actions",
  "docker.action.start": "Start",
  "docker.action.stop": "Stop",
  "docker.action.restart": "Restart",
  "docker.action.rm": "Remove",
  "docker.action.shell": "Shell",
  "docker.rm.arm": "Remove",
  "docker.rm.confirm": "Confirm Remove",
  "docker.rm.cancel": "Cancel",
  "docker.rm.container": "Container",
  // Inline arm-confirm gates for destructive lifecycle actions. Stop/restart
  // run remote commands with visible side effects, so the first click only
  // arms; the second (this label) executes. Start is non-destructive and
  // needs no gate.
  "docker.stop.confirm": "Confirm Stop",
  "docker.restart.confirm": "Confirm Restart",
  "docker.logs.title": "Logs",
  "docker.logs.close": "Close",
  "docker.logs.truncated": "Output truncated (size limit reached)",

  // Side panel — proxmox section
  "panel.proxmox": "Proxmox",

  // Proxmox panel
  "proxmox.unavailable":
    "Not a Proxmox host or insufficient permissions (pct requires root)",
  "proxmox.loading": "Loading Proxmox guests...",
  "proxmox.empty": "No containers or virtual machines found",
  "proxmox.refresh": "Refresh",
  // Section headings for the two guest types
  "proxmox.containers": "Containers",
  "proxmox.virtualMachines": "Virtual Machines",
  "proxmox.col.vmid": "VMID",
  "proxmox.col.name": "Name",
  "proxmox.col.status": "Status",
  "proxmox.col.actions": "Actions",
  "proxmox.action.start": "Start",
  "proxmox.action.stop": "Stop",
  "proxmox.action.reboot": "Reboot",
  // Same arm-confirm contract as the Docker panel: stop/reboot execute only
  // from the armed state. Start stays direct. Cancel reuses the existing
  // proxmox.snapshot.rollback.cancel label.
  "proxmox.stop.confirm": "Confirm Stop",
  "proxmox.reboot.confirm": "Confirm Reboot",
  "proxmox.action.shell": "Shell",
  "proxmox.action.snapshots": "Snapshots",
  "proxmox.snapshot.title": "Snapshots",
  "proxmox.snapshot.empty": "No snapshots",
  "proxmox.snapshot.close": "Close Snapshots",
  "proxmox.snapshot.create.label": "New snapshot name",
  "proxmox.snapshot.create.btn": "Create Snapshot",
  "proxmox.snapshot.rollback.arm": "Rollback",
  "proxmox.snapshot.rollback.confirm": "Confirm Rollback",
  "proxmox.snapshot.rollback.cancel": "Cancel",
  "proxmox.snapshot.rollback.warning":
    "Warning: rollback will discard the current guest state",
  "proxmox.snapshot.delete.arm": "Delete",
  "proxmox.snapshot.delete.confirm": "Confirm Delete",
  "proxmox.snapshot.delete.cancel": "Cancel",

  // Side panel — passwords section
  "panel.passwords": "Passwords",
  // Left sidebar — top-level passwords section entry
  "sidebar.passwords": "Passwords",

  // Password manager (independent second vault)
  "passwords.title": "Password Manager",
  "passwords.createMessage":
    "Create a separate master password to protect your saved passwords",
  "passwords.unlockMessage":
    "Enter the password manager's master password to unlock",
  "passwords.masterPassword": "Master Password",
  "passwords.newPassword": "Master Password",
  "passwords.confirmPassword": "Confirm Password",
  "passwords.newPasswordPlaceholder": "Choose a master password (min 12)",
  "passwords.confirmPlaceholder": "Re-enter password",
  "passwords.unlockPlaceholder": "Enter master password",
  "passwords.create": "Create Password Store",
  "passwords.unlock": "Unlock",
  "passwords.lock": "Lock",
  "passwords.add": "Add Password",
  "passwords.reveal": "Reveal",
  "passwords.hide": "Hide",
  "passwords.copy": "Copy",
  "passwords.edit": "Edit",
  "passwords.delete": "Delete",
  "passwords.deleteConfirm": "Confirm delete",
  "passwords.empty": "No passwords saved yet",
  "passwords.emptyHint": "Click Add Password to save your first one",
  "passwords.search": "Search passwords",
  "passwords.noResults": "No passwords match your search",
  "passwords.passwordRequired": "Password is required",
  "passwords.passwordTooShort": "Use at least {min} characters",
  "passwords.passwordMismatch": "Passwords don't match",
  "passwords.wrongPassword": "Wrong master password",
  "passwords.forgotPassword": "Forgot your password?",
  "passwords.capsLockOn": "Caps Lock is on",

  // Password manager — re-auth (reveal gate)
  "passwords.reauth.title": "Confirm Master Password",
  "passwords.reauth.message":
    "Re-enter your master password to reveal or copy this password.",
  "passwords.reauth.confirm": "Confirm",

  // Password manager — reset (erase) flow
  "passwords.reset.title": "Erase All Passwords",
  "passwords.reset.warning":
    "If you reset the password manager, ALL saved passwords will be permanently deleted. Your SSH vault and connection profiles are NOT affected.",
  "passwords.reset.irreversible": "This action cannot be undone.",
  "passwords.reset.confirmCheck":
    "I understand all saved passwords will be erased",
  "passwords.reset.confirm": "Erase Everything",

  // Password manager — entry add/edit dialog
  "passwords.entry.addTitle": "Add Password",
  "passwords.entry.editTitle": "Edit Password",
  "passwords.entry.fieldTitle": "Title",
  "passwords.entry.fieldUsername": "Username",
  "passwords.entry.fieldUrl": "URL",
  "passwords.entry.fieldCategory": "Category",
  "passwords.entry.fieldPassword": "Password",
  "passwords.entry.fieldNotes": "Notes",
  "passwords.entry.titlePlaceholder": "e.g. GitHub",
  "passwords.entry.usernamePlaceholder": "e.g. you@example.com",
  "passwords.entry.urlPlaceholder": "e.g. https://github.com",
  "passwords.entry.categoryPlaceholder": "e.g. Work",
  "passwords.entry.passwordPlaceholder": "Enter or generate a password",
  "passwords.entry.passwordEditPlaceholder":
    "Enter a new password to replace the current one",
  "passwords.entry.notesPlaceholder": "Optional notes",
  "passwords.entry.generate": "Generate",
  "passwords.generator.title": "Generator options",
  "passwords.generator.length": "Length",
  "passwords.generator.symbols": "Symbols",
  "passwords.generator.digits": "Digits",
  "passwords.generator.uppercase": "Uppercase",
  "passwords.generator.lowercaseNote": "Lowercase letters are always included.",
  "passwords.generator.open": "Generator options",
  "passwords.generator.generate": "Generate password",
  "passwords.entry.titleRequired": "Title is required",
  "passwords.entry.passwordRequired": "Password is required",
  "passwords.entry.editMetaHint":
    "Editing details only. This does not change the stored password — use “Set password” for that.",

  // ── Set / replace password (secret-only) dialog ──
  "passwords.setPassword": "Set password",
  "passwords.secret.title": "Set / Replace Password",
  "passwords.secret.warning":
    "This replaces the stored password (and notes) for “{title}”. The previous password cannot be recovered.",
  "passwords.secret.warningGeneric":
    "This replaces the stored password (and notes). The previous password cannot be recovered.",
  "passwords.secret.fieldNewPassword": "New password",
  "passwords.secret.fieldNewNotes": "Notes (replaces existing)",
  "passwords.secret.save": "Replace password",

  // ── Export / Import ──
  "passwords.export": "Export",
  "passwords.import": "Import",
  "passwords.exportTitle": "Export Passwords",
  "passwords.exportWarning":
    "The exported CSV file will contain ALL your passwords in plain text. " +
    "Store it in a secure location and delete it when no longer needed.",
  "passwords.exportMasterLabel": "Master password (required to export)",
  "passwords.exportMasterPlaceholder": "Enter your master password",
  "passwords.exportConfirm": "Export to CSV",
  "passwords.exportSuccess": "Exported {count} passwords to CSV",
  "passwords.importSuccess": "Imported {count} passwords",
  "passwords.importError": "Failed to import passwords",
  "passwords.exportError": "Failed to export passwords",

  // ── Settings dialog (change master + idle timeout) ──
  "passwords.settings.title": "Password Manager Settings",
  "passwords.settings.open": "Settings",
  "passwords.settings.changeMasterTitle": "Change master password",
  "passwords.settings.changeMasterHint":
    "Re-encrypts the password store under a new master password. You will need it to unlock from now on.",
  "passwords.settings.currentPassword": "Current master password",
  "passwords.settings.newPassword": "New master password",
  "passwords.settings.changeMasterAction": "Change master password",
  "passwords.settings.changeMasterSuccess": "Master password changed.",
  "passwords.settings.idleTitle": "Auto-lock timeout",
  "passwords.settings.idleHint":
    "Lock the password manager after this much inactivity.",
  "passwords.settings.idleLabel": "Lock after",
  "passwords.settings.idleMinutes": "{minutes} min",
  "passwords.settings.idleAction": "Save timeout",
  "passwords.settings.idleSuccess": "Auto-lock timeout saved.",

  // ── Toasts ──
  "toast.region": "Notifications",
  "toast.dismiss": "Dismiss notification",

  // ── Quick switcher (Cmd/Ctrl+P) ──
  "quickSwitcher.title": "Quick switcher",
  "quickSwitcher.placeholder": "Search sessions and profiles...",
  "quickSwitcher.sessions": "Open sessions",
  "quickSwitcher.profiles": "Profiles",
  "quickSwitcher.empty": "No matches found",
  "quickSwitcher.statusConnected": "Connected",
  "quickSwitcher.statusConnecting": "Connecting",
  "quickSwitcher.statusDisconnected": "Disconnected",

  // ── Session restore ──
  "restore.starting": "Restoring {count} sessions...",
  "restore.done": "Restored {count} sessions",
  "restore.partial": "{failed} of {total} sessions could not be reconnected",
} as const;

export type TranslationKey = keyof typeof en;
