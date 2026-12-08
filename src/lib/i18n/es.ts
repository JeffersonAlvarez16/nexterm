// lib/i18n/es.ts — Spanish translations

import type { TranslationKey } from "./en";

export const es: Record<TranslationKey, string> = {
  // Sidebar
  "sidebar.profiles": "Perfiles",
  "sidebar.sessions": "Sesiones Activas",
  "sidebar.search": "Buscar perfiles...",
  "sidebar.noProfiles": "Sin perfiles.",
  "sidebar.noProfilesCta": "Haz clic en + para crear uno.",
  "sidebar.noResults": "Sin coincidencias",
  "sidebar.loading": "Cargando...",
  "sidebar.newProfile": "Nuevo perfil",
  "sidebar.connecting": "Conectando...",
  "sidebar.connect": "Conectar",
  "sidebar.disconnect": "Desconectar",
  "sidebar.edit": "Editar",
  "sidebar.delete": "Eliminar",
  "sidebar.deleteConfirm": "Clic otra vez para confirmar",
  "sidebar.deleteConfirmTitle": "Eliminar Perfil",
  "sidebar.deleteConfirmMessage":
    "¿Estás seguro de eliminar '{name}'? Esta acción no se puede deshacer.",
  "sidebar.deleteConfirmActiveSession":
    "'{name}' tiene una conexión activa. Desconectá la sesión antes de eliminar.",
  "sidebar.deleteConfirmDelete": "Eliminar",
  "sidebar.deleteConfirmDisconnectDelete": "Desconectar y Eliminar",
  "sidebar.deleteConfirmDeleting": "Eliminando...",
  "sidebar.export": "Exportar Perfiles",
  "sidebar.import": "Importar Perfiles",
  "sidebar.newProfileShort": "Nuevo",
  "sidebar.exportSuccess": "{count} perfiles exportados",
  "sidebar.importSuccess":
    "{imported} perfiles importados ({skipped} omitidos)",
  "sidebar.importError": "Error al importar perfiles",
  "sidebar.noProfilesToExport": "No hay perfiles para exportar",
  "sidebar.exportDialog.title": "Exportar Perfiles",
  "sidebar.exportDialog.subtitle":
    "Exporta tus perfiles de conexión a un archivo",
  "sidebar.exportDialog.includePasswords": "Incluir contraseñas guardadas",
  "sidebar.exportDialog.exportPassword": "Contraseña de Exportación",
  "sidebar.exportDialog.confirmPassword": "Confirmar Contraseña",
  "sidebar.exportDialog.exportPasswordHint":
    "Esta contraseña será necesaria para importar en otro dispositivo",
  "sidebar.exportDialog.passwordRequired":
    "La contraseña de exportación es requerida",
  "sidebar.exportDialog.passwordMismatch": "Las contraseñas no coinciden",
  "sidebar.importPassword.title": "Exportación Encriptada",
  "sidebar.importPassword.message":
    "Esta exportación está encriptada. Ingresá la contraseña de exportación para importar.",
  "sidebar.importPassword.wrongPassword":
    "Contraseña de exportación incorrecta",
  "sidebar.newSession": "Nueva conexión",
  "sidebar.collapse": "Colapsar sidebar",
  "sidebar.expand": "Expandir sidebar",

  // Session states
  "session.connected": "Conectado",
  "session.connecting": "Conectando...",
  "session.authenticating": "Autenticando...",
  "session.disconnected": "Desconectado",
  "session.error": "Error",
  "session.disconnectedHint": "Se cerró la conexión con {host}.",
  "session.reconnect": "Reconectar",
  "session.close": "Cerrar sesión",

  // Connection dialog
  "connection.errorProfileNotFound": "Perfil no encontrado",
  "connection.errorUserNotFound": "Usuario no encontrado en el perfil",
  "connection.newTitle": "Nueva Conexión",
  "connection.editTitle": "Editar Perfil",
  "connection.name": "Nombre",
  "connection.host": "Host",
  "connection.port": "Puerto",
  "connection.username": "Usuario",
  "connection.auth": "Autenticación",
  "connection.password": "Contraseña",
  "connection.publicKey": "Clave Pública",
  "connection.passwordPlaceholder": "Opcional — se pedirá al conectar",
  "connection.rememberPassword": "Guardar contraseña",
  "connection.privateKeyPath": "Ruta de Clave Privada",
  "connection.browse": "Buscar…",
  "connection.browseKey": "Elegir un archivo de clave privada",
  "connection.save": "Guardar",
  "connection.saveConnect": "Guardar y Conectar",
  "connection.cancel": "Cancelar",
  "connection.test": "Probar",
  "connection.testing": "Probando\u2026",
  "connection.sectionConnection": "Conexión",
  "connection.environment": "Entorno",
  "connection.envDevelopment": "Desarrollo",
  "connection.envStaging": "Staging",
  "connection.envProduction": "Producción",
  "connection.sectionAuth": "Autenticaci\u00f3n",
  "connection.sectionOptions": "Opciones",
  "connection.sectionUsers": "Usuarios",
  "connection.addUser": "Agregar Usuario",
  "connection.removeUser": "Eliminar",
  "connection.defaultUser": "Predeterminado",
  "connection.userCount": "{count} usuarios",
  "connection.atLeastOneUser": "Se requiere al menos un usuario",
  "connection.usernameRequired":
    "El nombre de usuario es obligatorio para cada usuario",
  "connection.selectUser": "Seleccionar usuario",
  "connection.keyboardInteractive": "Interactivo por Teclado",
  "connection.agent": "Agente SSH",
  "connection.agentHint": "Usando agente SSH",
  "connection.keyboardInteractiveHint":
    "El servidor solicitará credenciales al conectar",
  "connection.testUser": "Probar conexi\u00f3n",
  "connection.testingUser": "Probando\u2026",
  "connection.testSuccess": "Conexi\u00f3n exitosa",
  "connection.testFailed": "Conexi\u00f3n fallida",
  "connection.testAuthFailed": "Credenciales rechazadas",
  "connection.testUntrusted": "Clave de host no confiable",
  "connection.testMitm": "Clave de host cambiada o revocada",
  "connection.sectionStartup": "Comandos de Inicio",
  "connection.startupPlaceholder":
    "Un comando por línea — se ejecutan al conectar",
  "connection.keygen.hint": "Generar nueva clave",
  "connection.nameRequired": "El nombre es obligatorio",
  "connection.hostRequired": "El host es obligatorio",
  "connection.portRange": "El puerto debe estar entre 1 y 65535",
  "connection.keyPathRequired": "La ruta de la clave privada es obligatoria",
  "connection.authMethod": "Método de autenticación",
  "connection.jumpHostSection": "Bastión / Jump Host",
  "connection.jumpHostEnable": "Conectar mediante Jump Host (ProxyJump)",
  "connection.jumpHostHint": "Enruta la conexión a través de un servidor bastión intermedio (ssh -J)",
  "connection.jumpHostHost": "Host del bastión",
  "connection.jumpHostPort": "Puerto del bastión",
  "connection.jumpHostUser": "Usuario del bastión",
  "connection.jumpHostAuthMethod": "Autenticación del bastión",
  "connection.jumpHostPassword": "Contraseña del bastión",
  "connection.jumpHostPasswordPlaceholder": "Opcional — se solicitará si está vacía",
  "connection.jumpHostKeyPath": "Clave privada del bastión",
  "connection.jumpHostPassphrase": "Frase de paso de la clave",
  "connection.jumpHostPassphrasePlaceholder": "Frase de paso opcional",
  "connection.jumpHostHostRequired": "El host del bastión es obligatorio",
  "connection.jumpHostUserRequired": "El usuario del bastión es obligatorio",
  "connection.jumpHostPortRange": "El puerto del bastión debe estar entre 1 y 65535",

  // Host key dialog
  "hostKey.unknownTitle": "Host Nuevo",
  "hostKey.changedTitle": "Clave de Host Modificada",
  "hostKey.unknownMessage": "Es la primera vez que te conectás a {host}.",
  "hostKey.changedWarning":
    "La clave del host {host} CAMBIÓ desde tu última conexión. Esto podría indicar un ataque man-in-the-middle.",
  "hostKey.changedAdvice":
    "Si no esperabas este cambio, desconectate inmediatamente y verificá el servidor.",
  "hostKey.keyType": "Tipo de clave",
  "hostKey.fingerprint": "Huella digital",
  "hostKey.oldFingerprint": "Anterior",
  "hostKey.newFingerprint": "Actual",
  "hostKey.host": "Host",
  "hostKey.details": "Detalles de Conexión",
  "hostKey.trustConnect": "Confiar y Conectar",
  "hostKey.connectWithoutSaving": "Conectar sin guardar",
  "hostKey.acceptNewKey": "Aceptar Nueva Clave",
  "hostKey.disconnect": "Desconectar",
  "hostKey.keyTypeChangedTitle": "Algoritmo de Clave Modificado",
  "hostKey.keyTypeChangedWarning":
    "La clave del host {host} CAMBIÓ y ahora usa un algoritmo diferente. Esto puede indicar un ataque man-in-the-middle.",
  "hostKey.keyTypeChangedAdvice":
    "No aceptes a menos que hayas verificado la nueva huella digital por un canal seguro y de confianza. Ante la duda, desconectate.",
  "hostKey.oldKeyType": "Algoritmo anterior",
  "hostKey.newKeyType": "Algoritmo actual",
  "hostKey.cancel": "Cancelar",
  "hostKey.copied": "¡Copiado!",

  // Auth prompt
  "auth.title": "Autenticación Requerida",
  "auth.enterPassword": "Ingresa la contraseña para {user}",
  "auth.password": "Contraseña",
  "auth.rememberKeychain": "Guardar contraseña",
  "auth.cancel": "Cancelar",
  "auth.connect": "Conectar",

  // Welcome / empty state (Lamplight launchpad)
  "welcome.title": "NexTerm",
  "welcome.connecting": "Conectando...",
  "welcome.message": "Selecciona un perfil para conectar, o crea uno nuevo.",
  "welcome.headline": "Listo cuando vos quieras",
  "welcome.subline": "Abri un servidor para iniciar una sesión.",
  "welcome.cta": "Conectar a un servidor",
  "welcome.hint": "o presioná ⌘N",
  "welcome.recent": "Recientes",
  "welcome.reconnect": "Reconectar",
  "welcome.connectingTo": "Conectando a {host}...",
  "welcome.cancelConnect": "Cancelar",
  // Sidebar groups (derived, presentational only)
  "sidebar.group.production": "PRODUCCIÓN",
  "sidebar.group.development": "DESARROLLO",
  "sidebar.group.certification": "CERTIFICACIÓN",
  "sidebar.group.staging": "STAGING",
  "sidebar.group.other": "PERFILES",
  // Connection dialog — folder field
  "connection.folder": "Carpeta",
  "connection.folderPlaceholder": "ej. Producción",
  // Sidebar credentials label
  "sidebar.credentials": "{n} credenciales",
  "sidebar.overflow": "Más acciones",
  "sidebar.moreActions": "Más opciones",
  "sidebar.collapseGroup": "Contraer grupo",
  "sidebar.expandGroup": "Expandir grupo",
  "sidebar.groupDragHint": "grupo ordenable, arrastrar para reordenar",

  // Side panel
  "panel.sftp": "Archivos",
  "panel.tunnels": "Túneles",
  "panel.history": "Historial",
  "panel.monitoring": "Monitoreo",
  "panel.close": "Cerrar panel",
  "panel.region": "Panel de sesión",
  "panel.sections": "Secciones del panel",
  "panel.group.workspace": "Espacio de trabajo",
  "panel.group.session": "Sesión",
  "panel.group.observability": "Observabilidad",
  "panel.group.infrastructure": "Infraestructura",

  // Monitoring panel
  "monitoring.title": "Monitor del Sistema",
  "monitoring.cpu": "CPU",
  "monitoring.ram": "RAM",
  "monitoring.disk": "Disco",
  "monitoring.net.rx": "Red RX",
  "monitoring.net.tx": "Red TX",
  "monitoring.processes": "Procesos",
  "monitoring.unsupported":
    "El monitoreo no está disponible en este host (requiere Linux /proc)",
  "monitoring.loading": "Iniciando monitor...",
  "monitoring.col.pid": "PID",
  "monitoring.col.user": "Usuario",
  "monitoring.col.cpu": "CPU%",
  "monitoring.col.mem": "MEM%",
  "monitoring.col.name": "Nombre",
  "monitoring.kill.arm": "Terminar",
  "monitoring.kill.confirm": "Confirmar",
  "monitoring.kill.cancel": "Cancelar",
  "monitoring.kill.pid": "PID",
  "monitoring.firstTick": "—",

  // Command history panel
  "history.empty": "Aún no hay comandos registrados",
  "history.captureOff": "La captura de comandos está desactivada",
  "history.enableCapture":
    "Activá la captura para empezar a registrar comandos",
  "history.filter": "Filtrar comandos...",
  "history.filterByHost": "Filtrar por host actual",
  "history.copy": "Copiar",
  "history.insert": "Insertar",
  "history.execute": "Ejecutar",
  "history.delete": "Eliminar comando",
  "history.clearAll": "Limpiar todo",
  "history.clearAllConfirmTitle": "¿Limpiar el historial de comandos?",
  "history.clearAllConfirmMessage":
    "Se eliminarán de forma permanente todos los comandos registrados. Esta acción no se puede deshacer.",
  "history.clearAllConfirm": "Limpiar historial",
  "history.clearAllCancel": "Cancelar",
  "history.captureToggleLabel": "Capturar comandos",
  "history.noticeTitle": "Aviso de privacidad",
  "history.noticeMessage":
    "El historial captura todo lo que escribís. Las contraseñas ingresadas en prompts pueden quedar registradas. Podés desactivar la captura o limpiar el historial en cualquier momento.",
  "history.noticeDismiss": "Entendido",

  // View toggle
  "view.label": "Vista de la sesión",
  "terminal.moreActions": "Acciones de terminal",
  "view.terminal": "Terminal",
  "view.files": "Archivos",
  "view.editor": "Editor",

  // In-app file editor
  "editor.save": "Guardar",
  "editor.saved": "Guardado",
  "editor.saving": "Guardando...",
  "editor.unsaved": "Cambios sin guardar",
  "editor.empty": "Abrí un archivo desde Archivos para editarlo",
  "editor.binaryHint":
    'Los archivos binarios no se pueden editar en la app. Usá "Abrir con App del sistema" en su lugar.',
  "editor.close": "Cerrar editor",
  "editor.tabClose": "Cerrar pestaña",

  // Terminal
  "terminal.newTab": "Nueva terminal",
  "terminal.closeTab": "Cerrar terminal",
  "terminal.renameTab": "Renombrar terminal",
  "terminal.connected": "Conectado",
  "terminal.copyHost": "Copiar usuario@host",
  "terminal.copied": "Copiado",
  "terminal.clearTerminal": "Limpiar terminal",
  "terminal.exportLog": "Exportar registro de terminal",
  "terminal.exportLogSuccess": "Registro de terminal exportado con éxito",
  "terminal.exportLogError": "Error al exportar el registro de terminal",
  "terminal.exportLogEmpty": "El búfer de la terminal está vacío",
  "terminal.exportLogCopied": "Búfer de la terminal copiado al portapapeles",
  "terminal.startRecording": "Grabar sesión (.cast)",
  "terminal.stopRecording": "Detener grabación (.cast)",
  "terminal.recordingStarted": "Grabación de sesión iniciada (.cast)",
  "terminal.recordingSaved": "Grabación de sesión guardada (.cast)",
  "terminal.recordingError": "Error al guardar la grabación de sesión",
  "terminal.envDevelopment": "Entorno de desarrollo",
  "terminal.envStaging": "Entorno de staging",
  "terminal.envProduction": "Entorno de producción",
  "terminal.noTerminal": "Sin terminal abierta. Hacé clic en + para crear una.",
  "terminal.splitHorizontal": "Dividir panel horizontalmente",
  "terminal.splitVertical": "Dividir panel verticalmente",
  "terminal.closePane": "Cerrar panel",
  "terminal.broadcastToggle": "Difundir",
  "terminal.broadcastToggleOn": "Difusión ACTIVA",
  "terminal.broadcastToggleOff": "Difusión inactiva",
  "terminal.broadcastBanner":
    "Difusión ACTIVA — teclas enviadas a todos los paneles",
  "terminal.broadcastAriaOn": "Desactivar difusión de teclado",
  "terminal.broadcastAriaOff": "Activar difusión de teclado",

  // Terminal a11y
  "terminal.ariaLabel": "Terminal",
  "terminal.status.disconnected": "Terminal desconectada",
  "terminal.status.connecting": "Conectando a la terminal",
  "terminal.status.authenticating": "Autenticando la sesión de la terminal",
  "terminal.status.connected": "Terminal conectada",
  "terminal.status.error": "Error de conexión de la terminal",

  // Terminal find-bar
  "terminal.find.placeholder": "Buscar en la terminal...",
  "terminal.find.matchCount": "{current} de {total}",
  "terminal.find.noMatches": "Sin coincidencias",
  "terminal.find.prevMatch": "Coincidencia anterior (Shift+Enter)",
  "terminal.find.nextMatch": "Siguiente coincidencia (Enter)",
  "terminal.find.closeSearch": "Cerrar búsqueda (Escape)",
  "terminal.find.caseToggle": "Distinguir mayúsculas",

  // Terminal paste guard (pastejacking protection)
  "terminal.paste.confirmTitle": "¿Pegar varias líneas?",
  "terminal.paste.confirmMessage":
    "Este pegado contiene {count} líneas y se ejecutará como comandos separados. Pegá solo si confiás en el origen.",
  "terminal.paste.cancel": "Cancelar",
  "terminal.paste.confirm": "Pegar de todos modos",
  "terminal.paste.dangerousProdTitle": "¡Comando peligroso en producción!",
  "terminal.paste.dangerousProdMessage":
    "Este pegado contiene un comando potencialmente destructivo en un servidor de PRODUCCIÓN. ¿Estás seguro de que deseas ejecutarlo?",

  // SFTP toolbar
  "sftp.upload": "Subir",
  "sftp.download": "Descargar",
  "sftp.refresh": "Actualizar",
  "sftp.newFolder": "Carpeta",
  "sftp.uploadTitle": "Subir archivos locales seleccionados al remoto",
  "sftp.downloadTitle": "Descargar archivos remotos seleccionados al local",
  "sftp.refreshTitle": "Actualizar ambos paneles",
  "sftp.newFolderTitle": "Nueva carpeta en remoto",

  // SFTP navigation
  "sftp.goBack": "Volver",
  "sftp.goForward": "Avanzar",
  "sftp.goHome": "Ir al directorio home",
  "sftp.navigateTo": "Navegar a la ruta",

  // SFTP pane
  "sftp.local": "Local",
  "sftp.remote": "Remoto",
  "sftp.goUp": "Subir",
  "sftp.searchRecursive": "Buscar archivos recursivamente...",
  "sftp.filterByName": "Filtrar por nombre...",
  "sftp.filter": "Filtrar",
  "sftp.search": "Buscar",
  "sftp.clearSearch": "Limpiar búsqueda",
  "sftp.searching": "Buscando...",
  "sftp.noFilterMatch": "Ningún archivo coincide",
  "sftp.noSearchResults": "Sin resultados",
  "sftp.emptyDir": "Directorio vacío",

  // SFTP column headers
  "sftp.colName": "Nombre",
  "sftp.colSize": "Tamaño",
  "sftp.colModified": "Modificado",
  "sftp.colPerms": "Permisos",
  "sftp.retry": "Reintentar",

  // SFTP init states
  "sftp.initFailed": "Error al inicializar SFTP",
  "sftp.initializing": "Inicializando SFTP...",

  // SFTP dialogs
  "sftp.newFolderTitle2": "Nueva Carpeta",
  "sftp.newFolderSubtitle": "Crear un nuevo directorio en el servidor remoto",
  "sftp.folderName": "Nombre de carpeta",
  "sftp.create": "Crear",
  "sftp.renameTitle": "Renombrar",
  "sftp.renameSubtitle": "Ingrese el nuevo nombre para este elemento",
  "sftp.newName": "Nuevo nombre",
  "sftp.rename": "Renombrar",
  "sftp.deleteTitle": "Eliminar",
  "sftp.deleteDir": '¿Eliminar directorio "{name}" y todo su contenido?',
  "sftp.deleteFile": '¿Eliminar "{name}"?',
  "sftp.deleteRecursiveWarning":
    "Esto eliminará recursivamente todos los archivos y subdirectorios.",
  "sftp.largeFileTitle": "Archivo Grande",
  "sftp.largeFileMessage":
    "Este archivo pesa {size}. Cargar archivos grandes puede tomar un momento y usar mucha memoria.",
  "sftp.openAnyway": "Abrir de Todos Modos",
  "sftp.openExternal": "Abrir con App del Sistema",
  "sftp.openWith": "Abrir con...",
  "sftp.downloading": "Descargando para abrir...",
  "sftp.downloadingProgress": "Descargando {name}...",
  "sftp.savingAs": "Guardando {name}...",
  "sftp.chooseApp": "Elegí la aplicación",
  "sftp.remoteEdit.title": "Guardar cambios en el servidor",
  "sftp.remoteEdit.message":
    'El archivo "{name}" fue guardado localmente. ¿Querés subir esos cambios al servidor?',
  "sftp.remoteEdit.closeMessage":
    "Hay cambios pendientes en archivos remotos. ¿Querés subirlos antes de cerrar?",
  "sftp.remoteEdit.upload": "Subir cambios",
  "sftp.remoteEdit.discard": "Descartar",
  "sftp.remoteEdit.cancel": "Cancelar",
  "sftp.remoteEdit.uploading": "Subiendo {name}...",

  // SFTP drag & drop (PR2)
  "sftp.dropToUpload": "Soltá los archivos acá para subir",
  "sftp.uploadError": "Error al subir {name}",
  "sftp.downloadError": "Error al descargar {name}",

  // Context menu
  "ctx.open": "Abrir",
  "ctx.upload": "Subir \u2B06",
  "ctx.download": "Descargar \u2B07",
  "ctx.rename": "Renombrar...",
  "ctx.delete": "Eliminar",
  "ctx.copyPath": "Copiar Ruta",
  "ctx.newFolder": "Nueva Carpeta...",
  "ctx.openExternal": "Abrir con App del Sistema",
  "ctx.openWith": "Abrir con...",
  "ctx.saveAsAndOpen": "Guardar Como y Abrir...",
  "ctx.refresh": "Actualizar",

  // File viewer
  "viewer.loading": "Cargando archivo...",
  "viewer.copyAll": "Copiar Todo",
  "viewer.copied": "¡Copiado!",
  "viewer.loadFull": "Cargar Archivo Completo",
  "viewer.truncatedBanner":
    "Mostrando las primeras {lines} líneas (el archivo puede tener más).",
  "viewer.binary": "Archivo binario — no se puede previsualizar",
  "viewer.tooLarge":
    "Archivo demasiado grande ({size}) — descárgalo para verlo",
  "viewer.searchPlaceholder": "Buscar...",
  "viewer.matchCount": "{current} de {total} coincidencias",
  "viewer.noMatches": "Sin coincidencias",
  "viewer.prevMatch": "Coincidencia anterior (Shift+Enter)",
  "viewer.nextMatch": "Siguiente coincidencia (Enter)",
  "viewer.closeSearch": "Cerrar búsqueda (Escape)",

  // Tunnels
  "tunnel.title": "Reenvío de Puertos",
  "tunnel.addTunnel": "+ Agregar Túnel",
  "tunnel.refreshTitle": "Actualizar lista de túneles",
  "tunnel.loading": "Cargando túneles...",
  "tunnel.empty": "Sin túneles configurados",
  "tunnel.emptyHint":
    "Crea un reenvío local (-L) o remoto (-R) para tunelizar conexiones a través de esta sesión SSH.",
  "tunnel.localForward": "Reenvío Local (-L)",
  "tunnel.remoteForward": "Reenvío Remoto (-R)",
  "tunnel.dynamicForward": "Reenvío Dinámico (-D / SOCKS5)",
  "tunnel.localShort": "Reenvío Local",
  "tunnel.remoteShort": "Reenvío Remoto",
  "tunnel.dynamicShort": "Proxy SOCKS5",
  "tunnel.start": "Iniciar",
  "tunnel.stop": "Detener",
  "tunnel.startTitle": "Iniciar túnel",
  "tunnel.stopTitle": "Detener túnel",
  "tunnel.deleteTitle": "Eliminar túnel",

  // Tunnel form
  "tunnelForm.title": "Agregar Túnel",
  "tunnelForm.typeLabel": "Tipo",
  "tunnelForm.labelField": "Etiqueta (opcional)",
  "tunnelForm.labelPlaceholder": "ej., Túnel de base de datos",
  "tunnelForm.listenLocal": "Escuchar (local)",
  "tunnelForm.listenRemote": "Escuchar (remoto)",
  "tunnelForm.listenDynamic": "Escuchar (proxy SOCKS5)",
  "tunnelForm.destRemote": "Destino (remoto)",
  "tunnelForm.destLocal": "Destino (local)",
  "tunnelForm.descLocal":
    "Reenviar conexiones desde un puerto local a través del túnel SSH hacia un destino remoto.",
  "tunnelForm.descRemote":
    "Solicitar al servidor que escuche en un puerto y reenvíe conexiones de vuelta a través del túnel.",
  "tunnelForm.descDynamic":
    "Inicia un proxy SOCKS5 local. Cada conexión se reenvía a través del túnel SSH hacia su destino. Usa 127.0.0.1 para restringir el acceso a esta máquina.",
  "tunnelForm.host": "Host",
  "tunnelForm.port": "Puerto",
  "tunnelForm.sshEquiv": "Equivalente SSH:",
  "tunnelForm.cancel": "Cancelar",
  "tunnelForm.submit": "Agregar Túnel",

  // Transfer overlay
  "transfer.title": "Transferencias",
  "transfer.clear": "Limpiar",
  "transfer.clearCompleted": "Limpiar completadas",
  "transfer.cancel": "Cancelar transferencia",
  "transfer.remove": "Quitar de la lista",

  // Theme picker
  "theme.picker": "Seleccionar tema",

  // Status bar
  "status.connection": "{count} conexión",
  "status.connections": "{count} conexiones",
  "status.terminal": "{count} terminal",
  "status.terminals": "{count} terminales",

  // Settings / Language
  "settings.language": "Idioma",
  "settings.en": "EN",
  "settings.es": "ES",

  // Settings dialog
  "settings.title": "Ajustes",
  "settings.open": "Ajustes",
  "settings.theme": "Tema",
  "settings.themeHint":
    "Se aplica a la interfaz y a todas las terminales abiertas.",
  "settings.themeLabel": "Tema de color",
  "settings.languageHint":
    "Idioma de la interfaz. Se guarda en este dispositivo.",
  "settings.fontSize": "Tamaño de fuente de la terminal",
  "settings.fontSizeHint": "Afecta a todas las terminales abiertas.",
  "settings.fontSizeValue": "{size} px",
  "settings.fontSizeIncrease": "Aumentar el tamaño de fuente",
  "settings.fontSizeDecrease": "Reducir el tamaño de fuente",
  "settings.fontSizeReset": "Restablecer",
  "settings.mouse": "Ratón de la terminal",
  "settings.mouseHint": "Se aplica a todas las terminales abiertas.",
  "settings.copyOnSelect": "Copiar al seleccionar",
  "settings.copyOnSelectHint":
    "Seleccionar texto con el ratón lo copia al portapapeles.",
  "settings.rightClickPaste": "Pegar con clic derecho",
  "settings.rightClickPasteHint":
    "El clic derecho pega el portapapeles en lugar de abrir el menú contextual.",
  "settings.autoLock": "Bloqueo automático del gestor de contraseñas",
  "settings.autoLockHint":
    "Se configura desde el gestor de contraseñas, que debe estar desbloqueado para cambiarlo.",
  "settings.autoLockCurrent": "Se bloquea tras {minutes} min de inactividad",
  "settings.autoLockUnavailable":
    "Desbloquea el gestor de contraseñas para ver este ajuste.",

  // Experimental remote access
  "remote.title": "Acceso remoto (experimental)",
  "remote.toggle": "Habilitar acceso remoto",
  "remote.hint": "Una vez activado, el acceso remoto sigue habilitado al bloquear la bóveda, suspender la Mac o reiniciar NexTerm.",
  "remote.unlockHint": "Desbloquea la bóveda SSH para activar el acceso remoto, emparejar dispositivos o cambiar las sesiones compartidas.",
  "remote.devicesUnavailable": "NexTerm no puede leer el registro de dispositivos emparejados (remote/devices.json). Es posible que el archivo esté dañado o que no se pueda acceder a él.",
  "remote.pair": "Vincular dispositivo",
  "remote.inviteQr": "Código QR de vinculación de un solo uso",
  "remote.approvalTitle": "Solicitud de vinculación",
  "remote.compareHint": "Verifica que ambos códigos coincidan. Escribe el código que aparece en tu teléfono para aprobar la vinculación.",
  "remote.codeInput": "Código de tu teléfono",
  "remote.deviceName": "Nombre del dispositivo",
  "remote.approve": "Aprobar",
  "remote.deny": "Rechazar",
  "remote.devices": "Dispositivos vinculados",
  "remote.connected": "Conectado",
  "remote.disconnected": "Desconectado",
  "remote.revoke": "Revocar",
  "remote.shareHint": "Comparte cada sesión conectada con dispositivos específicos. El acceso a archivos es el mismo que tiene el usuario SSH y puede exponer datos sensibles. Las terminales y descargas de sesiones de producción o sin clasificar requieren aprobación en la PC.",
  "remote.shareNone": "Sin compartir",
  "remote.shareRead": "Solo listar",
  "remote.shareTerminal": "Listar y usar terminal",
  "remote.shareFiles": "Listar y acceder a archivos (SFTP)",
  "remote.shareTerminalFiles": "Listar, usar terminal y acceder a archivos (SFTP)",
  "remote.shareUpload": "Permitir subidas (SFTP)",
  "remote.uploadApprovalTitle": "Aprobar subida desde el teléfono",
  "remote.uploadApprovalHint": "Aprueba solo si esperas esta subida. La aprobación se aplica a una sola solicitud.",
  "remote.uploadBytes": "bytes",
  "remote.uploadOverwriteYes": "Sobrescribir: sí",
  "remote.uploadOverwriteNo": "Sobrescribir: no",
  "remote.uploadApprovalError": "No se pudo resolver la solicitud de subida.",
  "remote.downloadApprovalTitle": "Aprobar descarga en el teléfono",
  "remote.downloadApprovalHint": "Esta sesión es de producción o no está clasificada. Aprueba solo si esperas esta solicitud. La aprobación se aplica a una sola descarga.",
  "remote.terminalApprovalTitle": "¿Permitir una terminal desde el teléfono?",
  "remote.terminalApprovalHint": "Esta sesión es de producción o no está clasificada. Aprueba solo si esperas esta solicitud. La aprobación se aplica a una sola terminal.",
  "remote.terminalApprovalError": "No se pudo resolver la solicitud de terminal.",
  "remote.activeTerminals": "Terminales de teléfono activas",
  "remote.closeTerminal": "Cerrar terminal",
  "remote.error": "No se pudo administrar el acceso remoto.",
  "remote.approvalError": "No se pudo aprobar la vinculación. Verifica el código, el nombre y la vigencia de la invitación.",

  // Vault
  "vault.createMessage":
    "Creá una contraseña maestra para proteger tus credenciales",
  "vault.enterPassword": "Ingresá tu contraseña maestra para desbloquear",
  "vault.masterPassword": "Contraseña Maestra",
  "vault.newPassword": "Contraseña Maestra",
  "vault.confirmPassword": "Confirmar Contraseña",
  "vault.enterPasswordPlaceholder": "Ingresá la contraseña maestra",
  "vault.newPasswordPlaceholder": "Elegí una contraseña maestra",
  "vault.confirmPlaceholder": "Repetí la contraseña",
  "vault.unlock": "Desbloquear",
  "vault.create": "Crear Bóveda",
  "vault.passwordRequired": "La contraseña es requerida",
  "vault.passwordTooShort": "Usá al menos {min} caracteres",
  "vault.passwordMismatch": "Las contraseñas no coinciden",
  "vault.wrongPassword": "Contraseña maestra incorrecta",
  "vault.forgotPassword": "¿Olvidaste tu contraseña?",
  "vault.reset.title": "Restablecer Bóveda",
  "vault.reset.warning":
    "Si restablecés la bóveda, TODAS las contraseñas guardadas se eliminarán permanentemente. Tus perfiles de conexión se mantienen, pero vas a tener que volver a ingresar las contraseñas de cada uno.",
  "vault.reset.irreversible": "Esta acción no se puede deshacer.",
  "vault.reset.confirm": "Restablecer Bóveda",
  "vault.reset.success":
    "La bóveda fue restablecida. Creá una nueva contraseña maestra.",
  "vault.strength.label": "Fortaleza de la contraseña",
  "vault.strength.weak": "Débil",
  "vault.strength.fair": "Aceptable",
  "vault.strength.strong": "Fuerte",
  "vault.revealPassword": "Mostrar contraseña",
  "vault.hidePassword": "Ocultar contraseña",
  "vault.capsLockOn": "Bloq Mayús está activado",
  "vault.storeCredentialFailed":
    "No se pudo guardar la contraseña en la bóveda. No quedó almacenada.",

  // About dialog
  "about.button": "Acerca de NexTerm",
  "about.title": "Acerca de NexTerm",
  "about.description":
    "Cliente SSH multiplataforma con terminal, SFTP, tunelización y más.",
  "about.version": "Versión {version}",
  "about.viewOnGitHub": "Ver proyecto en GitHub",
  "about.checkUpdates": "Buscar actualizaciones",
  "about.checking": "Buscando...",
  "about.upToDate": "Ya tenés la última versión",

  // Update
  "update.available": "Actualización Disponible",
  "update.newVersion": "La versión {version} está disponible",
  "update.releaseNotes": "Notas de la Versión",
  "update.updateNow": "Actualizar Ahora",
  "update.later": "Más Tarde",
  "update.downloading": "Descargando actualización...",
  "update.installing": "Instalando actualización...",
  "update.progress": "{percentage}% ({downloaded} / {total})",
  "update.error": "Error en la actualización",
  "update.retry": "Reintentar",
  "update.critical": "Actualización Crítica Requerida",
  "update.criticalMessage":
    "Se debe instalar una actualización de seguridad crítica antes de continuar",
  "update.statusBadge": "Actualización disponible",

  // Onboarding Tour
  "tour.welcome.title": "Bienvenido a NexTerm",
  "tour.welcome.description":
    "Tu cliente SSH de terminal. Vamos a hacer un recorrido rápido por la interfaz.",
  "tour.profiles.title": "Perfiles de Conexión",
  "tour.profiles.description":
    "Tus servidores guardados aparecen aquí. Cada perfil puede tener múltiples usuarios con distintas credenciales.",
  "tour.newProfile.title": "Crear un Perfil",
  "tour.newProfile.description":
    "Hacé clic aquí para agregar un nuevo servidor. Podés configurar host, puerto y múltiples usuarios.",
  "tour.importExport.title": "Importar y Exportar",
  "tour.importExport.description":
    "Hacé backup de tus perfiles o importalos desde otro dispositivo.",
  "tour.search.title": "Búsqueda Rápida",
  "tour.search.description":
    "Escribí para filtrar perfiles por nombre, host o usuario.",
  "tour.workspace.title": "Tu Espacio de Trabajo",
  "tour.workspace.description":
    "Una vez conectado, tu terminal, explorador SFTP y túneles aparecen aquí.",
  "tour.statusBar.title": "Barra de Estado",
  "tour.statusBar.description":
    "Muestra conexiones activas y configuración de idioma. Hacé clic en '?' en cualquier momento para repetir este tour.",
  "tour.next": "Siguiente",
  "tour.back": "Atrás",
  "tour.skip": "Omitir",
  "tour.done": "Listo",
  "tour.stepOf": "{current} de {total}",
  "tour.helpButton": "Tour",

  // Startup commands preview dialog
  "startup.title": "¿Ejecutar comandos de inicio?",
  "startup.subtitle":
    "Estos comandos se ejecutarán en la nueva sesión. Revísalos antes de confirmar.",
  "startup.run": "Ejecutar",
  "startup.cancel": "Omitir",

  // MFA / keyboard-interactive challenge dialog
  "mfa.title": "Autenticación Requerida",
  "mfa.submit": "Enviar",
  "mfa.cancel": "Cancelar",

  // Snippets
  "snippets.pickerTitle": "Snippets",
  "snippets.manage": "Administrar",
  "snippets.searchPlaceholder": "Buscar snippets...",
  "snippets.empty": "Sin snippets. Hacé clic en Administrar para agregar uno.",
  "snippets.fillVariables": "Completar variables",
  "snippets.preview": "Vista previa",
  "snippets.insert": "Insertar",
  "snippets.execute": "Ejecutar",
  "snippets.managerTitle": "Administrar Snippets",
  "snippets.addSnippet": "Agregar Snippet",
  "snippets.editSnippet": "Editar Snippet",
  "snippets.name": "Nombre",
  "snippets.template": "Plantilla",
  "snippets.folder": "Carpeta (opcional)",
  "snippets.favorite": "Favorito",
  "snippets.save": "Guardar",
  "snippets.cancel": "Cancelar",
  "snippets.delete": "Eliminar",
  "snippets.deleteConfirm": "¿Eliminar este snippet?",
  "snippets.namePlaceholder": "ej. Listar archivos",
  "snippets.templatePlaceholder": "ej. ls -la {{path:text:.}}",
  "snippets.noSnippets": "Sin snippets todavía.",
  "snippets.openSnippets": "Abrir snippets",

  // SFTP conflict resolution
  "sftp.conflict.title": "El archivo ya existe",
  "sftp.conflict.subtitle":
    "Ya existe un archivo con ese nombre en el destino.",
  "sftp.conflict.fileName": "Archivo",
  "sftp.conflict.existingSize": "Tamaño existente",
  "sftp.conflict.incomingSize": "Tamaño entrante",
  "sftp.conflict.existingModified": "Última modificación",
  "sftp.conflict.skip": "Omitir",
  "sftp.conflict.skipAll": "Omitir todo",
  "sftp.conflict.overwrite": "Sobreescribir",
  "sftp.conflict.overwriteAll": "Sobreescribir todo",

  // General
  "general.ok": "OK",
  "general.cancel": "Cancelar",
  "general.save": "Guardar",
  "general.close": "Cerrar",
  "general.error": "Error",
  "general.loading": "Cargando...",

  // SSH key generation dialog
  "keygen.title": "Generar clave SSH",
  "keygen.algorithm": "Algoritmo",
  "keygen.comment": "Comentario",
  "keygen.commentPlaceholder": "usuario@hostname",
  "keygen.passphrase": "Frase de contraseña",
  "keygen.passphrasePlaceholder": "Opcional — dejar en blanco para sin frase",
  "keygen.filename": "Nombre de archivo",
  "keygen.filenamePlaceholder": "ej. id_ed25519",
  "keygen.generate": "Generar",
  "keygen.generating": "Generando…",
  "keygen.cancel": "Cancelar",
  "keygen.publicKeyLabel":
    "Clave pública — agregá esto al ~/.ssh/authorized_keys de tu servidor",
  "keygen.copyPublicKey": "Copiar",
  "keygen.copied": "Copiado!",
  "keygen.useThisKey": "Usar esta clave",
  "keygen.done": "Listo",
  "keygen.errorAlreadyExists": "La clave ya existe",
  "keygen.hint": "Generar nueva clave",

  // Side panel — docker section
  "panel.docker": "Docker",

  // Docker panel
  "docker.unavailable":
    "Docker no está disponible en este host (no instalado o sin permisos)",
  "docker.loading": "Cargando contenedores...",
  "docker.empty": "No se encontraron contenedores",
  "docker.refresh": "Actualizar",
  "docker.col.name": "Nombre",
  "docker.col.image": "Imagen",
  "docker.col.state": "Estado",
  "docker.col.status": "Status",
  "docker.col.ports": "Puertos",
  "docker.col.actions": "Acciones",
  "docker.action.start": "Iniciar",
  "docker.action.stop": "Detener",
  "docker.action.restart": "Reiniciar",
  "docker.action.rm": "Eliminar",
  "docker.action.shell": "Shell",
  "docker.rm.arm": "Eliminar",
  "docker.rm.confirm": "Confirmar",
  "docker.rm.cancel": "Cancelar",
  "docker.rm.container": "Contenedor",
  // Puertas de confirmación armada para acciones destructivas del ciclo de vida.
  "docker.stop.confirm": "Confirmar detención",
  "docker.restart.confirm": "Confirmar reinicio",
  "docker.logs.title": "Logs",
  "docker.logs.close": "Cerrar",
  "docker.logs.truncated": "Salida truncada (límite de tamaño alcanzado)",

  // Side panel — proxmox section
  "panel.proxmox": "Proxmox",

  // Proxmox panel
  "proxmox.unavailable":
    "No es un host Proxmox o sin permisos suficientes (pct requiere root)",
  "proxmox.loading": "Cargando equipos Proxmox...",
  "proxmox.empty": "No se encontraron contenedores ni máquinas virtuales",
  "proxmox.refresh": "Actualizar",
  // Encabezados de sección para los dos tipos de invitado
  "proxmox.containers": "Contenedores",
  "proxmox.virtualMachines": "Máquinas Virtuales",
  "proxmox.col.vmid": "VMID",
  "proxmox.col.name": "Nombre",
  "proxmox.col.status": "Estado",
  "proxmox.col.actions": "Acciones",
  "proxmox.action.start": "Iniciar",
  "proxmox.action.stop": "Detener",
  "proxmox.action.reboot": "Reiniciar",
  // Mismo contrato de confirmación armada que el panel Docker.
  "proxmox.stop.confirm": "Confirmar detención",
  "proxmox.reboot.confirm": "Confirmar reinicio",
  "proxmox.action.shell": "Shell",
  "proxmox.action.snapshots": "Snapshots",
  "proxmox.snapshot.title": "Snapshots",
  "proxmox.snapshot.empty": "Sin snapshots",
  "proxmox.snapshot.close": "Cerrar Snapshots",
  "proxmox.snapshot.create.label": "Nombre del nuevo snapshot",
  "proxmox.snapshot.create.btn": "Crear Snapshot",
  "proxmox.snapshot.rollback.arm": "Rollback",
  "proxmox.snapshot.rollback.confirm": "Confirmar Rollback",
  "proxmox.snapshot.rollback.cancel": "Cancelar",
  "proxmox.snapshot.rollback.warning":
    "Advertencia: el rollback descartará el estado actual del equipo",
  "proxmox.snapshot.delete.arm": "Eliminar",
  "proxmox.snapshot.delete.confirm": "Confirmar Eliminación",
  "proxmox.snapshot.delete.cancel": "Cancelar",

  // Side panel — passwords section
  "panel.passwords": "Contraseñas",
  // Left sidebar — top-level passwords section entry
  "sidebar.passwords": "Contraseñas",

  // Password manager (independent second vault)
  "passwords.title": "Gestor de Contraseñas",
  "passwords.createMessage":
    "Creá una contraseña maestra separada para proteger tus contraseñas guardadas",
  "passwords.unlockMessage":
    "Ingresá la contraseña maestra del gestor para desbloquear",
  "passwords.masterPassword": "Contraseña Maestra",
  "passwords.newPassword": "Contraseña Maestra",
  "passwords.confirmPassword": "Confirmar Contraseña",
  "passwords.newPasswordPlaceholder": "Elegí una contraseña maestra (mín. 12)",
  "passwords.confirmPlaceholder": "Repetí la contraseña",
  "passwords.unlockPlaceholder": "Ingresá la contraseña maestra",
  "passwords.create": "Crear Gestor de Contraseñas",
  "passwords.unlock": "Desbloquear",
  "passwords.lock": "Bloquear",
  "passwords.add": "Agregar Contraseña",
  "passwords.reveal": "Mostrar",
  "passwords.hide": "Ocultar",
  "passwords.copy": "Copiar",
  "passwords.edit": "Editar",
  "passwords.delete": "Eliminar",
  "passwords.deleteConfirm": "Confirmar eliminación",
  "passwords.empty": "Aún no hay contraseñas guardadas",
  "passwords.emptyHint":
    "Hacé clic en Agregar Contraseña para guardar la primera",
  "passwords.search": "Buscar contraseñas",
  "passwords.noResults": "Ninguna contraseña coincide con la búsqueda",
  "passwords.passwordRequired": "La contraseña es requerida",
  "passwords.passwordTooShort": "Usá al menos {min} caracteres",
  "passwords.passwordMismatch": "Las contraseñas no coinciden",
  "passwords.wrongPassword": "Contraseña maestra incorrecta",
  "passwords.forgotPassword": "¿Olvidaste tu contraseña?",
  "passwords.capsLockOn": "Bloq Mayús está activado",

  // Password manager — re-auth (reveal gate)
  "passwords.reauth.title": "Confirmar Contraseña Maestra",
  "passwords.reauth.message":
    "Volvé a ingresar tu contraseña maestra para mostrar o copiar esta contraseña.",
  "passwords.reauth.confirm": "Confirmar",

  // Password manager — reset (erase) flow
  "passwords.reset.title": "Borrar Todas las Contraseñas",
  "passwords.reset.warning":
    "Si restablecés el gestor de contraseñas, TODAS las contraseñas guardadas se eliminarán permanentemente. Tu bóveda SSH y tus perfiles de conexión NO se ven afectados.",
  "passwords.reset.irreversible": "Esta acción no se puede deshacer.",
  "passwords.reset.confirmCheck":
    "Entiendo que todas las contraseñas guardadas se borrarán",
  "passwords.reset.confirm": "Borrar Todo",

  // Password manager — entry add/edit dialog
  "passwords.entry.addTitle": "Agregar Contraseña",
  "passwords.entry.editTitle": "Editar Contraseña",
  "passwords.entry.fieldTitle": "Título",
  "passwords.entry.fieldUsername": "Usuario",
  "passwords.entry.fieldUrl": "URL",
  "passwords.entry.fieldCategory": "Categoría",
  "passwords.entry.fieldPassword": "Contraseña",
  "passwords.entry.fieldNotes": "Notas",
  "passwords.entry.titlePlaceholder": "ej. GitHub",
  "passwords.entry.usernamePlaceholder": "ej. vos@ejemplo.com",
  "passwords.entry.urlPlaceholder": "ej. https://github.com",
  "passwords.entry.categoryPlaceholder": "ej. Trabajo",
  "passwords.entry.passwordPlaceholder": "Ingresá o generá una contraseña",
  "passwords.entry.passwordEditPlaceholder":
    "Ingresá una nueva contraseña para reemplazar la actual",
  "passwords.entry.notesPlaceholder": "Notas opcionales",
  "passwords.entry.generate": "Generar",
  "passwords.generator.title": "Opciones del generador",
  "passwords.generator.length": "Longitud",
  "passwords.generator.symbols": "Símbolos",
  "passwords.generator.digits": "Dígitos",
  "passwords.generator.uppercase": "Mayúsculas",
  "passwords.generator.lowercaseNote":
    "Las letras minúsculas siempre se incluyen.",
  "passwords.generator.open": "Opciones del generador",
  "passwords.generator.generate": "Generar contraseña",
  "passwords.entry.titleRequired": "El título es requerido",
  "passwords.entry.passwordRequired": "La contraseña es requerida",
  "passwords.entry.editMetaHint":
    "Solo se editan los datos. Esto no cambia la contraseña guardada — usá «Definir contraseña» para eso.",

  // ── Definir / reemplazar contraseña (solo secreto) ──
  "passwords.setPassword": "Definir contraseña",
  "passwords.secret.title": "Definir / Reemplazar Contraseña",
  "passwords.secret.warning":
    "Esto reemplaza la contraseña guardada (y las notas) de «{title}». La contraseña anterior no se puede recuperar.",
  "passwords.secret.warningGeneric":
    "Esto reemplaza la contraseña guardada (y las notas). La contraseña anterior no se puede recuperar.",
  "passwords.secret.fieldNewPassword": "Nueva contraseña",
  "passwords.secret.fieldNewNotes": "Notas (reemplazan las existentes)",
  "passwords.secret.save": "Reemplazar contraseña",

  // ── Exportar / Importar ──
  "passwords.export": "Exportar",
  "passwords.import": "Importar",
  "passwords.exportTitle": "Exportar Contraseñas",
  "passwords.exportWarning":
    "El archivo CSV exportado contendrá TODAS tus contraseñas en texto plano. " +
    "Guardalo en un lugar seguro y eliminalo cuando ya no lo necesites.",
  "passwords.exportMasterLabel": "Contraseña maestra (requerida para exportar)",
  "passwords.exportMasterPlaceholder": "Ingresá tu contraseña maestra",
  "passwords.exportConfirm": "Exportar a CSV",
  "passwords.exportSuccess": "{count} contraseñas exportadas a CSV",
  "passwords.importSuccess": "{count} contraseñas importadas",
  "passwords.importError": "Error al importar contraseñas",
  "passwords.exportError": "Error al exportar contraseñas",

  // ── Ajustes (cambiar maestra + tiempo de inactividad) ──
  "passwords.settings.title": "Ajustes del Gestor de Contraseñas",
  "passwords.settings.open": "Ajustes",
  "passwords.settings.changeMasterTitle": "Cambiar contraseña maestra",
  "passwords.settings.changeMasterHint":
    "Vuelve a cifrar el gestor con una nueva contraseña maestra. La necesitarás para desbloquear de ahora en más.",
  "passwords.settings.currentPassword": "Contraseña maestra actual",
  "passwords.settings.newPassword": "Nueva contraseña maestra",
  "passwords.settings.changeMasterAction": "Cambiar contraseña maestra",
  "passwords.settings.changeMasterSuccess": "Contraseña maestra cambiada.",
  "passwords.settings.idleTitle": "Tiempo de bloqueo automático",
  "passwords.settings.idleHint":
    "Bloquea el gestor de contraseñas tras este tiempo de inactividad.",
  "passwords.settings.idleLabel": "Bloquear tras",
  "passwords.settings.idleMinutes": "{minutes} min",
  "passwords.settings.idleAction": "Guardar tiempo",
  "passwords.settings.idleSuccess": "Tiempo de bloqueo automático guardado.",

  // ── Notificaciones ──
  "toast.region": "Notificaciones",
  "toast.dismiss": "Descartar notificación",

  // ── Selector rápido (Cmd/Ctrl+P) ──
  "quickSwitcher.title": "Selector rápido",
  "quickSwitcher.placeholder": "Buscar sesiones y perfiles...",
  "quickSwitcher.sessions": "Sesiones abiertas",
  "quickSwitcher.profiles": "Perfiles",
  "quickSwitcher.empty": "Sin coincidencias",
  "quickSwitcher.statusConnected": "Conectado",
  "quickSwitcher.statusConnecting": "Conectando",
  "quickSwitcher.statusDisconnected": "Desconectado",

  // ── Restauración de sesiones ──
  "restore.starting": "Restaurando {count} sesiones...",
  "restore.done": "Se restauraron {count} sesiones",
  "restore.partial": "No se pudieron reconectar {failed} de {total} sesiones",
};
