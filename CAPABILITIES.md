# GNOME Extended Online Accounts

Este mapa orienta quem desenvolve e testa a integração do Proton e do Microsoft 365 com o GNOME. O objetivo é conectar várias contas pelo painel **Contas online**, sem aplicar patches ao GNOME Online Accounts (GOA) ou às Configurações. As operações remotas requerem [validação com contas reais](README.md#validação-com-contas-de-teste).

## Experiência de uso

Em **Configurações → Contas online → Conectar uma conta → Outro**, escolha **Proton** ou **Microsoft 365**. O aplicativo cadastra a Microsoft no provedor `ms_graph` e o Proton no provedor `geoa`. O GNOME exibe quatro interruptores por conta. No Proton, cada [ponte local](README.md#proton) mantém a própria sessão.

O teste isolado com GOA 3.58.1 e Configurações 51.2.1 confirmou o carregamento de um módulo GIO externo, a chamada para adicionar uma conta e os nomes individuais de duas contas fictícias. O painel [usa “Outro” para tipos desconhecidos](https://github.com/GNOME/gnome-control-center/blob/51.2.1/panels/online-accounts/cc-online-account-provider-row.c#L54-L71) e [lê o nome das contas salvas](https://github.com/GNOME/gnome-control-center/blob/51.2.1/panels/online-accounts/cc-online-account-row.c#L94-L97). O módulo depende de uma interface privada do GOA. O teste não incluiu credenciais, sincronização ou acesso a serviços reais.

## Módulos e dependências

| Módulo | Resultado esperado | Depende de |
|---|---|---|
| `accounts` | Adicionar, identificar, reconectar e remover contas. Isolar os segredos de cada conta no chaveiro da sessão. | Nenhum |
| `proton-mail` | Ativar ou desativar o conjunto IMAP, identidade de envio e SMTP da ponte local. | `accounts` |
| `proton-calendar` | Integrar uma coleção CalDAV da ponte ao Calendário. | `accounts` |
| `proton-contacts` | Integrar uma agenda CardDAV da ponte ao Contatos. | `accounts` |
| `proton-drive` | Expor a montagem verificada da conta ativa ao GOA enquanto Arquivos estiver habilitado. A montagem externa segue ativa quando o serviço é desligado. | `accounts` |
| `microsoft-login` | Entrar pelo navegador com autenticação multifator e solicitar acesso apenas aos serviços selecionados. | `accounts` |
| `onedrive` | Abrir, enviar, editar, mover e excluir arquivos e pastas no Arquivos. | `microsoft-login` |
| `outlook-mail` | Ler, enviar e organizar mensagens e anexos em um cliente de e-mail compatível. | `microsoft-login` |
| `outlook-calendar` | Sincronizar eventos e convites nos dois sentidos com o Calendário. | `microsoft-login` |
| `outlook-contacts` | Sincronizar e editar a agenda pessoal no Contatos. | `microsoft-login` |

Os serviços Proton podem ser ativados de forma independente. Os serviços da Microsoft compartilham o login e têm autorizações separadas.

## Login corporativo

A organização já dispõe de um registro autorizado no Microsoft Entra. Antes do primeiro teste real, confirme se o registro aceita [clientes de desktop e o endereço de retorno do navegador](https://learn.microsoft.com/en-us/entra/identity-platform/scenario-desktop-app-registration). O aplicativo deve usar seu próprio registro, sem incorporar um segredo de cliente no pacote.

O [teams-linux-rs](https://github.com/gutopardini/teams-linux-rs/blob/cdacea9cbfcd61e30221295fe2d1b85e3339ba84/docs/auth-port.md) serve apenas como referência de autenticação. Chats, canais e chamadas do Teams ficam fora do escopo. O login deve abrir o navegador do sistema e usar [OAuth 2.0 com PKCE](https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-auth-code-flow). A organização controla a autenticação multifator e a disponibilidade do [código de dispositivo](https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-device-code). O projeto não importa cookies, tokens nem a identidade de aplicativo do Teams ou do Owl.

### Permissões por serviço

Estas são as permissões delegadas propostas para os dados da própria conta. A lista não comprova que a organização já concedeu todas elas. O aplicativo deve solicitar acesso conforme a pessoa ativa cada serviço.

| Acesso | Permissões | O que verificar |
|---|---|---|
| Identidade e sessão | `openid`, `offline_access`, `User.Read` | Identificar a conta com [Microsoft Graph `/me`](https://learn.microsoft.com/en-us/graph/api/user-get) e renovar a sessão conforme a [política do Microsoft Entra](https://learn.microsoft.com/en-us/entra/identity-platform/scopes-oidc). |
| OneDrive | `Files.ReadWrite` | [Enviar um arquivo](https://learn.microsoft.com/en-us/graph/api/driveitem-put-content) e conferir o conteúdo no Arquivos. |
| Outlook | `Mail.ReadWrite`, `Mail.Send` | Salvar um rascunho e [enviar uma mensagem](https://learn.microsoft.com/en-us/graph/api/user-sendmail). A edição da caixa postal não concede envio. |
| Calendário | `Calendars.ReadWrite` | [Criar um evento](https://learn.microsoft.com/en-us/graph/api/user-post-events), editá-lo no Outlook e conferir a alteração no Calendário. |
| Contatos | `Contacts.ReadWrite` | [Criar um contato](https://learn.microsoft.com/en-us/graph/api/user-post-contacts), editá-lo no Contatos e conferir a alteração no Outlook. |

Quando faltar consentimento, a organização pode disponibilizar a [solicitação de acesso](https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/configure-admin-consent-workflow) no Microsoft Entra. Uma recusa ou concessão incompleta interrompe a tentativa sem substituir as permissões anteriores. É possível tentar novamente com menos serviços.

## Compatibilidade com o GNOME

O [GVfs](https://github.com/GNOME/gvfs/blob/1.62.0/daemon/gvfsbackendonedrive.c#L1181-L1194) e o [Evolution Data Server](https://github.com/GNOME/evolution-data-server/blob/3.62.2/src/modules/gnome-online-accounts/module-gnome-online-accounts.c#L122-L157) reconhecem tipos específicos de provedor. Cada integração precisa demonstrar uma operação real no aplicativo de destino antes de ser considerada funcional.
