#!/usr/bin/env python3
"""Generate gettext catalogs for KeepassGTK.

The source language is American English; `po/pt_BR.po` and `po/pt.po` are
complete translations reconstructed from the original Portuguese strings.
Every other existing catalog is refreshed in place, preserving any non-empty
translations; new locales from `/tmp/locales.txt` (when present) are added as
ready empty catalogs that fall back to English until translated.
"""
import re
import pathlib
import datetime

ROOT = pathlib.Path(__file__).resolve().parent.parent
SRC = ROOT / "src"
PO = ROOT / "po"

DOMAIN = "keepassgtk"
VERSION = "0.1.0"


def unescape(s: str) -> str:
    """Turn the inner text of a Rust string literal into its runtime value."""
    out = []
    i = 0
    n = len(s)
    while i < n:
        c = s[i]
        if c == "\\" and i + 1 < n:
            nxt = s[i + 1]
            mapping = {
                "n": "\n",
                "t": "\t",
                "r": "\r",
                "0": "\0",
                '"': '"',
                "'": "'",
                "\\": "\\",
            }
            if nxt in mapping:
                out.append(mapping[nxt])
                i += 2
                continue
            if nxt == "x" and i + 3 < n:
                try:
                    out.append(chr(int(s[i + 2 : i + 4], 16)))
                    i += 4
                    continue
                except ValueError:
                    pass
            if nxt == "u" and i + 2 < n and s[i + 2] == "{":
                end = s.find("}", i + 3)
                if end != -1:
                    try:
                        out.append(chr(int(s[i + 3 : end], 16)))
                        i = end + 1
                        continue
                    except ValueError:
                        pass
            if nxt == "\n":
                # Rust line continuation: drop the newline and leading blanks.
                i += 2
                while i < n and s[i] in " \t":
                    i += 1
                continue
            out.append(nxt)
            i += 2
            continue
        out.append(c)
        i += 1
    return "".join(out)


def po_escape(s: str) -> str:
    return (
        s.replace("\\", "\\\\")
        .replace('"', '\\"')
        .replace("\n", "\\n")
        .replace("\t", "\\t")
        .replace("\r", "\\r")
    )


LITERAL = r'"((?:\\.|[^"\\])*)"'
TR_PATTERNS = [
    re.compile(r"crate::i18n::tr\(\s*" + LITERAL + r"\s*,?\s*\)", re.S),
    re.compile(r"crate::i18n::tr_fmt\(\s*" + LITERAL, re.S),
    re.compile(r"crate::i18n::tr_args\(\s*" + LITERAL, re.S),
]

msgids = {}


def add(msgid, ref):
    msgids.setdefault(msgid, [])
    if ref not in msgids[msgid]:
        msgids[msgid].append(ref)


for path in sorted(SRC.rglob("*.rs")):
    text = path.read_text(encoding="utf-8")
    rel = str(path.relative_to(ROOT))
    for pat in TR_PATTERNS:
        for m in pat.finditer(text):
            raw = m.group(1)
            value = unescape(raw)
            if not value:
                continue
            line = text.count("\n", 0, m.start()) + 1
            add(value, f"{rel}:{line}")

# Messages translated through constants rather than a literal argument.
readonly = pathlib.Path(SRC / "core/db.rs").read_text(encoding="utf-8")
m = re.search(r'pub const READONLY_MESSAGE: &str = "((?:\\.|[^"\\])*)"\s*;', readonly, re.S)
if m:
    add(unescape(m.group(1)), "src/core/db.rs:60")

stats = pathlib.Path(SRC / "gui/statistics.rs").read_text(encoding="utf-8")
m = re.search(r'const HIBP_TEXT: &str = "((?:\\.|[^"\\])*)"\s*;', stats, re.S)
if m:
    add(unescape(m.group(1)), "src/gui/statistics.rs:39")

add("Extended ASCII", "src/core/password_rules.rs:26")

# Portuguese originals reconstructed from the pre-translation source.
PT = {}
manifest = pathlib.Path("/tmp/final_map.tsv")
if manifest.exists():
    for line in manifest.read_text(encoding="utf-8").splitlines():
        if "\t" not in line:
            continue
        pt_raw, en_raw = line.split("\t", 1)
        PT.setdefault(unescape(en_raw), unescape(pt_raw))

PT.update(
    {
        "Database {} is open read-only — convert it to KDBX 4 to save.": "Banco {} aberto somente para leitura — converta para KDBX 4 para salvar.",
        "Argon2d (iterations: {}, memory: {} MiB, parallelism: {})": "Argon2d (iterações: {}, memória: {} MiB, paralelismo: {})",
        "Argon2id (iterations: {}, memory: {} MiB, parallelism: {})": "Argon2id (iterações: {}, memória: {} MiB, paralelismo: {})",
        "Password has been used {} times": "A senha foi usada {} vezes",
        "No KeePassHTTP data found": "Nenhum dado do KeePassHTTP encontrado",
        "Icon {}": "Ícone {}",
        "{} KeePassHTTP field(s) converted": "{} campo(s) do KeePassHTTP convertido(s)",
        "Custom icon {} — {} entry/entries": "Ícone personalizado {} — {} entrada(s)",
        "{} icon(s) removed": "{} ícone(s) removido(s)",
        "{} unused icon(s) removed": "{} ícone(s) não utilizado(s) removido(s)",
        "Open URL in browser": "Abrir URL no navegador",
        "Copy URL": "Copiar URL",
        "Download favicon": "Baixar favicon",
        "Generate a password": "Gerar uma senha",
        "Size:": "Tamanho:",
        "Edit Name": "Editar Nome",
        "Add attachment": "Adicionar anexo",
        "Ignore Auto-Submit for this entry": "Ignorar Auto-Envio para esta entrada",
        "Additional URLs": "URLs adicionais",
        "Additional URL": "URL adicional",
        "Custom icon {}": "Ícone personalizado {}",
        "Custom icon {} — {}": "Ícone personalizado {} — {}",
        "(USER) {}": "(USUÁRIO) {}",
        "Unable to read: {}": "Não foi possível ler: {}",
        "Quality: {}": "Qualidade: {}",
        "Characters: {}": "Caracteres: {}",
        "Entropy: {} bits": "Entropia: {} bits",
        'A passkey will be created for the account "{}" and stored in the database.': 'Uma chave de acesso será criada para a conta "{}" e guardada no banco de dados.',
        'Sign in to the account "{}".': 'Entrar na conta "{}".',
        "Open the browser by double-clicking the URL field in the displayed entry": "Abra o navegador clicando duas vezes no campo URL na entrada exibida",
        "Theme:": "Tema:",
        "Use the entry URL to match the window for global Auto-Type": "Use o URL de entrada para coincidir com a janela para Auto-Digitar global",
        "Match the URL scheme (example: https://example.com)": "Corresponder ao esquema URL (exemplo: https://example.com)",
        "Unable to save: {}": "Não foi possível salvar: {}",
        "Show only entries that have a URL": "Mostrar apenas entradas que tenham uma URL",
        "{} characters": "{} caracteres",
        "Download All Favicons": "Baixar Todos os Favicons",
        "Paste items": "Colar itens",
        "Export XML": "Exportar XML",
        "Show QR Code": "Exibir QR Code",
        "Download Favicon": "Baixar Favicon",
        "Favicon updated": "Favicon atualizado",
        "No entries pending favicon": "Nenhuma entrada pendente de favicon",
        "Choose which entry should receive each token. The suggestions are based on the issuer, account name and URL of the entries.": "Escolha qual entrada deve receber cada token. As sugestões são baseadas no emissor, no nome da conta e na URL das entradas.",
        "Imported token": "Token importado",
        "Create a new entry": "Criar uma nova entrada",
        "Do not import": "Não importar",
        "Choose another entry": "Escolher outra entrada",
        "has TOTP": "já tem TOTP",
        "Choose Entry": "Escolher Entrada",
        "Aegis JSON": "JSON do Aegis",
        "Aegis HTML": "HTML do Aegis",
        "Plain text (otpauth URIs)": "Texto simples (URIs otpauth)",
        "Google Authenticator QR": "QR do Google Authenticator",
        "Encrypted 2FAS backups are not supported. Export a plain JSON backup instead.": "Backups criptografados do 2FAS não são suportados. Exporte um backup JSON sem criptografia.",
        "Unable to decrypt the TOTP Authenticator backup": "Não foi possível descriptografar o backup do TOTP Authenticator",
        "Invalid TOTP Authenticator backup": "Backup do TOTP Authenticator inválido",
        "Encrypted Ente Auth backups are not supported. Export a plain text file instead.": "Backups criptografados do Ente Auth não são suportados. Exporte um arquivo de texto sem criptografia.",
        "SQLite databases are not supported. Export the tokens from the authenticator app instead.": "Bancos de dados SQLite não são suportados. Exporte os tokens pelo próprio aplicativo autenticador.",
        "Ctrl+N  New entry\nCtrl+O  Open database\nCtrl+S  Save\nCtrl+F  Search\nCtrl+L  Lock\nCtrl+Q  Quit": "Ctrl+N  Nova entrada\nCtrl+O  Abrir banco de dados\nCtrl+S  Salvar\nCtrl+F  Pesquisar\nCtrl+L  Bloquear\nCtrl+Q  Sair",
        "Waiting": "Aguardando",
        "Found": "Encontrado",
        "Not found": "Não encontrado",
        "KeePass password manager for GNOME": "Gerenciador de senhas KeePass para GNOME",
        "CSV file": "Arquivo CSV",
        "HTML file": "Arquivo HTML",
        "XML file": "Arquivo XML",
        "Copy TOTP": "Copiar TOTP",
        "Show TOTP": "Mostrar TOTP",
        "Open URL": "Abrir URL",
        "{} entry/entries": "{} entrada(s)",
        "{} group/groups": "{} grupo(s)",
        "{} entry/entries and {} group/groups": "{} entrada(s) e {} grupo(s)",
        "0 of {}": "0 de {}",
        "{} of {} — {} favicon(s) found": "{} de {} — {} favicon(s) encontrado(s)",
        "{} moved": "{} movido(s)",
        "{} pasted": "{} colado(s)",
        "{} items selected": "{} itens selecionados",
        "{} cut": "{} recortado(s)",
        "{} copied": "{} copiado(s)",
        "{} item(s) moved to the trash": "{} item(ns) movido(s) para a lixeira",
        "{} item(s) deleted": "{} item(ns) apagado(s)",
        "Permanently delete {}?{}": "Apagar permanentemente {}?{}",
        "Delete {}? Groups outside the trash will be moved to the trash and those already in it will be permanently deleted.": "Apagar {}? Os grupos fora da lixeira serão movidos para a lixeira e os que já estão nela serão apagados permanentemente.",
        "Move {} to the trash?{}": "Mover {} para a lixeira?{}",
        '"{}" moved to the trash': '"{}" movida para a lixeira',
        '"{}" deleted': '"{}" apagada',
        'Move "{}" to the trash?': 'Mover "{}" para a lixeira?',
        'Permanently delete "{}"? This action cannot be undone.': 'Apagar "{}" permanentemente? Esta ação não pode ser desfeita.',
        "Backup created: {}": "Backup criado: {}",
        "{} entry/entries merged": "{} entrada(s) mesclada(s)",
        "This database is in an old format (KDBX 3) that KeepassGTK cannot save. Open it in KeePassXC, use \"Database > Change Database Format\" to convert it to KDBX 4 and try again.": "Este banco está em um formato antigo (KDBX 3) que o KeepassGTK não consegue salvar. Abra-o no KeePassXC, use \"Banco de dados > Converter\" para KDBX 4 e tente novamente.",
        "WARNING: This report requires sending information to the online service Have I Been Pwned (https://haveibeenpwned.com). If you continue, the passwords in the database will be hashed and the first five characters of those hashes will be sent securely to this service. Your database remains secure and cannot be reconstructed from this information. However, the number of passwords sent and your IP address will be exposed to this service.": "CUIDADO: Este relatório requer o envio de informações para o serviço online Have I Been Pwned (https://haveibeenpwned.com). Se você prosseguir, as senhas do banco de dados serão criptografadas e os cinco primeiros caracteres dessas senhas serão enviados com segurança para este serviço. Seu banco de dados permanece seguro e não pode ser reconstruído com essas informações. No entanto, o número de senhas enviadas e o seu endereço IP serão expostos a este serviço.",
        "The database stays open for applications and the browser extension. Set a password or PIN to unlock the interface.": "O banco de dados continuará aberto para os aplicativos e para a extensão do navegador. Defina uma senha ou PIN para desbloquear a interface.",
        "Keeps the database decrypted in memory so applications and the browser extension can keep accessing it while the interface asks for the password or PIN set below.": "Mantém o banco de dados descriptografado em memória para que os aplicativos e a extensão do navegador continuem a acessá-lo, enquanto a interface pede a senha ou PIN definida abaixo.",
        "Browsers installed via Snap or Flatpak need additional permissions to access the integration service.": "Navegadores instalados via Snap ou Flatpak precisam de permissões adicionais para acessar o serviço de integração.",
        "With the restriction enabled, only the programs in this list can read and write passwords through the Secret Service. An empty list blocks all programs. Entries can be the full executable path (/usr/bin/firefox) or just the name (firefox).": "Com a restrição ativada, apenas os programas desta lista podem ler e gravar senhas pelo Secret Service. Uma lista vazia bloqueia todos os programas. As entradas podem ser o caminho completo do executável (/usr/bin/firefox) ou apenas o nome (firefox).",
        "The interface is locked. The database remains available to applications and the browser extension.": "A interface está bloqueada. O banco de dados continua disponível para os aplicativos e para a extensão do navegador.",
        'Browsers installed using Snap or Flatpak are not supported. The KeepassGTK browser extension is required for browser integration to work. Download it on the <a href="https://github.com/alexcavecchia/KeepassGTK">project page</a>': 'Navegadores instalados utilizando Snap ou Flatpak não são suportados. A extensão do navegador KeepassGTK é necessária para que a integração com o navegador funcione. Baixe-o na <a href="https://github.com/alexcavecchia/KeepassGTK">página do projeto</a>',
        "Documentation": "Documentação",
        "KeepassGTK is a fork of KeePassXC, ported to Rust and GTK4/LibAdwaita.": "KeepassGTK é um fork do KeePassXC, portado para Rust e GTK4/LibAdwaita.",
        "KeePassXC creators https://keepassxc.org/team/": "criadores de KeePassXC https://keepassxc.org/team/",
        # Strings added while converting the interface to American English.
        "+": "+",
        "1Password CSV": "CSV do 1Password",
        "?": "?",
        "Add Entry": "Adicionar Entrada",
        "Attach File": "Anexar arquivo",
        "Backup": "Backup",
        "Bitwarden JSON": "JSON do Bitwarden",
        "CSV": "CSV",
        "CSV exported": "CSV exportado",
        "Could not add attachment": "Não foi possível adicionar o anexo",
        "Could not add entry": "Não foi possível adicionar a entrada",
        "Could not delete entry": "Não foi possível excluir a entrada",
        "Could not export group": "Não foi possível exportar o grupo",
        "Could not save": "Não foi possível salvar",
        "Could not save attachment": "Não foi possível salvar o anexo",
        "Could not update entry": "Não foi possível atualizar a entrada",
        "Edit Entry": "Editar Entrada",
        "Entry added": "Entrada adicionada",
        "Entry updated": "Entrada atualizada",
        "Export CSV": "Exportar CSV",
        "Export HTML": "Exportar HTML",
        "Favicon": "Favicon",
        "HTML exported": "HTML exportado",
        "Hex": "Hexadecimal",
        "Import 1Password": "Importar 1Password",
        "Import 1Password CSV": "Importar CSV do 1Password",
        "Import Bitwarden": "Importar Bitwarden",
        "Import Bitwarden JSON": "Importar JSON do Bitwarden",
        "Import CSV": "Importar CSV",
        "Import KeePass1": "Importar KeePass1",
        "Import KeePass1 KDB": "Importar KDB do KeePass1",
        "Import OPVault": "Importar OPVault",
        "KeePass1 (KDB)": "KeePass1 (KDB)",
        "KeepassGTK": "KeepassGTK",
        "No attachments": "Sem anexos",
        "OPVault": "OPVault",
        "SSH_AUTH_SOCK override": "Substituição de SSH_AUTH_SOCK",
        "SSH_AUTH_SOCK value": "Valor de SSH_AUTH_SOCK",
        "SSH_SK_PROVIDER value": "Valor de SSH_SK_PROVIDER",
        "Share Group": "Compartilhar Grupo",
        "TOTP": "TOTP",
        "URL": "URL",
        "URL copied": "URL copiada",
        "Username copied": "Nome de usuário copiado",
        "{USERNAME}{TAB}{PASSWORD}{ENTER}": "{USERNAME}{TAB}{PASSWORD}{ENTER}",
        "Only entries that store a passkey credential are listed here.": "Somente entradas que armazenam uma chave de acesso são listadas aqui.",
        # TOTP dialogs, setup and the all-tokens window.
        "Copy": "Copiar",
        "Cancel": "Cancelar",
        "Save": "Salvar",
        "Import": "Importar",
        "Export": "Exportar",
        "No username": "Sem nome de usuário",
        "Set up TOTP": "Configurar TOTP",
        "Configure TOTP": "Configurar TOTP",
        "Secret key": "Chave secreta",
        "Type": "Tipo",
        "Time-based (TOTP)": "Baseado em tempo (TOTP)",
        "Steam": "Steam",
        "Custom": "Personalizado",
        "Custom settings": "Configurações personalizadas",
        "Algorithm": "Algoritmo",
        "Digits": "Dígitos",
        "Period (seconds)": "Período (segundos)",
        "Remove TOTP": "Remover TOTP",
        "Invalid TOTP settings.": "Configurações de TOTP inválidas.",
        "You have entered an invalid secret key. The key must be in Base32 format.": "Você inseriu uma chave secreta inválida. A chave deve estar no formato Base32.",
        "There was an error creating the QR code.": "Ocorreu um erro ao criar o código QR.",
        "NOTE: These TOTP settings are custom and may not work with other authenticators.": "NOTA: Estas configurações de TOTP são personalizadas e podem não funcionar com outros autenticadores.",
        "One-time passwords": "Senhas de uso único",
        "No TOTP tokens": "Nenhum token TOTP",
        "Set up a TOTP token in the entry editor to see it here.": "Configure um token TOTP no editor de entradas para vê-lo aqui.",
        "Codes refresh automatically while this window is open.": "Os códigos são atualizados automaticamente enquanto esta janela estiver aberta.",
        "{}s": "{}s",
        "Import TOTP": "Importar TOTP",
        "TOTP (Aegis, Google Authenticator…)": "TOTP (Aegis, Google Authenticator…)",
        "TOTP: Aegis JSON": "TOTP: JSON do Aegis",
        "TOTP: Aegis HTML": "TOTP: HTML do Aegis",
        "TOTP: plain text": "TOTP: texto simples",
        "TOTP: Google Authenticator": "TOTP: Google Authenticator",
        "Export TOTP": "Exportar TOTP",
        "This database does not contain any TOTP tokens.": "Este banco de dados não contém nenhum token TOTP.",
        "TOTP exported": "TOTP exportado",
        "Exported {} tokens.": "{} tokens exportados.",
        "Imported {} tokens": "{} tokens importados",
        "The file is empty": "O arquivo está vazio",
        "No TOTP tokens were found in this file": "Nenhum token TOTP foi encontrado neste arquivo",
        "Invalid JSON: {}": "JSON inválido: {}",
        "Encrypted Aegis backups are not supported. Export a plain (unencrypted) JSON backup instead.": "Backups criptografados do Aegis não são suportados. Exporte um backup JSON simples (sem criptografia).",
        "Encrypted backups are not supported. Export a plain backup instead.": "Backups criptografados não são suportados. Exporte um backup simples.",
        "Unsupported JSON backup format": "Formato de backup JSON não suportado",
        "Unsupported HTML backup: no TOTP table found": "Backup HTML não suportado: nenhuma tabela TOTP encontrada",
        "No tokens were found in the Google Authenticator export": "Nenhum token foi encontrado na exportação do Google Authenticator",
        "Invalid Google Authenticator migration data": "Dados de migração do Google Authenticator inválidos",
        "TOTP copied": "TOTP copiado",
        "Password and TOTP copied": "Senha e TOTP copiados",
        "Select an entry first": "Selecione uma entrada primeiro",
        "This entry does not have TOTP": "Esta entrada não possui TOTP",
        "Copy Password and TOTP": "Copiar senha e TOTP",
        "{TOTP}{ENTER}": "{TOTP}{ENTER}",
        "Lock": "Bloquear",
        "Add New Entry": "Adicionar nova entrada",
        "View or Edit Entry": "Ver ou editar entrada",
        "Copy Username to Clipboard": "Copiar nome de usuário para a área de transferência",
        "Copy Password to Clipboard": "Copiar senha para a área de transferência",
        "Copy URL to Clipboard": "Copiar URL para a área de transferência",
        "URL options": "Opções de URL",
        "Welcome": "Bem-vindo",
        "Locked": "Bloqueado",
        "Main": "Principal",
        "Select": "Selecionar",
        "No database is open": "Nenhum banco de dados está aberto",
        "Attachments - {}": "Anexos - {}",
        "Save Attachment": "Salvar anexo",
        "Export Group": "Exportar grupo",
        "Password for shared database": "Senha para banco de dados compartilhado",
        "Imported {} entries": "{} entradas importadas",
        "Database password": "Senha do banco de dados",
        "Import OPVault folder": "Importar pasta OPVault",
        "Word list": "Lista de palavras",
        "(SYSTEM) eff_large.wordlist": "(SISTEMA) eff_large.wordlist",
        "Placeholders: {USERNAME} {PASSWORD} {TITLE} {URL} {TAB} {ENTER} {SPACE} {DELAY 100}": "Marcadores: {USERNAME} {PASSWORD} {TITLE} {URL} {TAB} {ENTER} {SPACE} {DELAY 100}",
        "UUID:": "UUID:",
        "Convert KeePassHTTP data": "Converter dados do KeePassHTTP",
        "AES-KDF ({} rounds)": "AES-KDF ({} rodadas)",
        "URLs": "URLs",
        "URL": "URL",
        "Breadcrumb": "Caminho",
        "File Name": "Nome do arquivo",
        "Group": "Grupo",
        "Manage": "Gerenciar",
        "Browsers installed using Snap or Flatpak are not supported. The KeepassGTK browser extension is required for browser integration to work. Download it on the <a href=\"https://github.com/alexcavecchia/KeepassGTK\">project page</a>": "Navegadores instalados utilizando Snap ou Flatpak não são suportados. A extensão do navegador KeepassGTK é necessária para que a integração com o navegador funcione. Baixe-o na <a href=\"https://github.com/alexcavecchia/KeepassGTK\">página do projeto</a>",
    }
)

def read_catalog(path):
    """Return (translations, plural) from an existing catalog."""
    translations = {}
    plural = None
    if not path.exists():
        return translations, plural
    text = path.read_text(encoding="utf-8")
    m = re.search(r'^"Plural-Forms: ((?:\\.|[^"\\])*)\\n"$', text, re.M)
    if m:
        plural = unescape(m.group(1))
    for block in text.split("\n\n"):
        if "msgid " not in block:
            continue
        ids = re.findall(r'^msgid "((?:\\.|[^"\\])*)"', block, re.M)
        strs = re.findall(r'^msgstr "((?:\\.|[^"\\])*)"', block, re.M)
        if ids and strs and strs[-1]:
            translations[unescape(ids[-1])] = unescape(strs[-1])
    return translations, plural


# When the migration manifest is unavailable, reuse translations already
# present in the Portuguese catalogs so the script can be re-run safely.
for name in ("pt_BR.po", "pt.po"):
    existing_translations, _ = read_catalog(PO / name)
    for msgid, msgstr in existing_translations.items():
        PT.setdefault(msgid, msgstr)

missing = [m for m in msgids if m not in PT]
if missing:
    print(f"warning: {len(missing)} messages without a Portuguese original:")
    for m in missing:
        print("  ", repr(m))

now = datetime.datetime.now().strftime("%Y-%m-%d %H:%M%z")


def header(language, plural="nplurals=2; plural=(n > 1);", translated=False):
    return (
        'msgid ""\n'
        'msgstr ""\n'
        f'"Project-Id-Version: {DOMAIN} {VERSION}\\n"\n'
        '"Report-Msgid-Bugs-To: \\n"\n'
        f'"POT-Creation-Date: {now}\\n"\n'
        f'"PO-Revision-Date: {now}\\n"\n'
        '"Last-Translator: \\n"\n'
        f'"Language-Team: {language}\\n"\n'
        f'"Language: {language}\\n"\n'
        '"MIME-Version: 1.0\\n"\n'
        '"Content-Type: text/plain; charset=UTF-8\\n"\n'
        '"Content-Transfer-Encoding: 8bit\\n"\n'
        f'"Plural-Forms: {plural}\\n"\n'
    )


DEFAULT_PLURAL = "nplurals=2; plural=(n > 1);"


def write_catalog(
    path,
    language,
    translate=False,
    plural=DEFAULT_PLURAL,
    translations=None,
):
    entries = []
    for msgid in sorted(msgids):
        refs = " ".join(msgids[msgid])
        if translate:
            msgstr = PT.get(msgid, "")
        elif translations is not None:
            msgstr = translations.get(msgid, "")
        else:
            msgstr = ""
        entries.append(
            f"#: {refs}\n"
            f'msgid "{po_escape(msgid)}"\n'
            f'msgstr "{po_escape(msgstr)}"\n'
        )
    path.write_text(header(language, plural, translate) + "\n" + "\n".join(entries), encoding="utf-8")


PO.mkdir(exist_ok=True)

# Template.
entries = []
for msgid in sorted(msgids):
    refs = " ".join(msgids[msgid])
    entries.append(f"#: {refs}\n" f'msgid "{po_escape(msgid)}"\n' 'msgstr ""\n')
pot_header = (
    'msgid ""\n'
    'msgstr ""\n'
    f'"Project-Id-Version: PACKAGE VERSION\\n"\n'
    '"Report-Msgid-Bugs-To: \\n"\n'
    f'"POT-Creation-Date: {now}\\n"\n'
    '"PO-Revision-Date: YEAR-MO-DA HO:MI+ZONE\\n"\n'
    '"Last-Translator: FULL NAME <EMAIL@ADDRESS>\\n"\n'
    '"Language-Team: LANGUAGE <LL@li.org>\\n"\n'
    '"Language: \\n"\n'
    '"MIME-Version: 1.0\\n"\n'
    '"Content-Type: text/plain; charset=UTF-8\\n"\n'
    '"Content-Transfer-Encoding: 8bit\\n"\n'
)
(PO / f"{DOMAIN}.pot").write_text(
    pot_header + "\n" + "\n".join(entries), encoding="utf-8"
)

write_catalog(PO / "pt_BR.po", "pt_BR", translate=True)
write_catalog(PO / "pt.po", "pt", translate=True)

# Refresh every existing language catalog so its message list, source
# references and timestamp stay current, while preserving any existing
# translations. New locales are also added when /tmp/locales.txt is present.
locales = {path.stem for path in PO.glob("*.po")}
locale_list = pathlib.Path("/tmp/locales.txt")
if locale_list.exists():
    for line in locale_list.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line:
            continue
        locales.add(re.split(r"[_.@]", line)[0])

for lang in sorted(locales):
    if lang in {"pt", "pt_BR", "en"}:
        continue
    path = PO / f"{lang}.po"
    translations, plural = read_catalog(path)
    write_catalog(
        path,
        lang,
        plural=plural or DEFAULT_PLURAL,
        translations=translations,
    )

print(f"messages: {len(msgids)}  pt translations: {sum(1 for m in msgids if m in PT)}  catalogs: {len(list(PO.glob('*.po')))}")
