# GNOME Extended Online Accounts

Conecte uma conta corporativa do Microsoft 365 ou uma conta Proton em **Configurações → Contas online → Outro**. Cada conta reúne os interruptores **Correio**, **Calendário**, **Contatos** e **Arquivos**. O aplicativo e o módulo GIO são escritos em Rust. O pacote preserva os binários do GNOME.

> [!IMPORTANT]
> Versão experimental para Fedora 45, GNOME Online Accounts (GOA) 3.58.x e Configurações 51.2.1. O módulo usa uma interface privada do GOA. O painel atribui o título **Outro** a provedores externos. Após o cadastro, as contas aparecem com seus nomes individuais. Os testes isolados usam contas fictícias. Veja o [roteiro de validação real](#validação-com-contas-de-teste).

## Microsoft 365

Use o registro de aplicativo autorizado pela sua organização. Confirme que a plataforma **Aplicativos móveis e de área de trabalho** aceita o retorno `http://localhost`. O navegador retorna para uma porta local temporária. O fluxo utiliza OAuth 2.0 com PKCE e segue as exigências de autenticação multifator do Microsoft Entra.

1. Abra **GNOME Extended Online Accounts** pelo menu do GNOME ou escolha **Outro** no painel de contas.
2. Selecione **Microsoft 365**. Informe o ID do diretório e o ID do aplicativo, ambos em formato GUID. Não use segredo de cliente.
3. Selecione os serviços desejados e clique em **Entrar com a Microsoft**. Se a organização permitir, você também pode escolher **Usar código de dispositivo**. Digite o código somente na página oficial da Microsoft e confira o aplicativo antes de autorizar.
4. Confira a conta em **Contas online**. Para atualizar uma conta com o mesmo registro, repita o login neste aplicativo com **Reconectar conta existente** e selecione todos os serviços que deseja manter.

O aplicativo pede `openid`, `offline_access`, `User.Read` e as [permissões delegadas de cada serviço](CAPABILITIES.md#permissões-por-serviço). O Graph precisa retornar o campo `mail`. Se a organização negar parte das permissões, a operação para antes de salvar a conta. Reduza a seleção ou solicite autorização. O aplicativo não usa sessões do Teams ou do Owl.

O GOA recebe a conta `ms_graph` pelo barramento da sessão e gerencia o chaveiro e a renovação dos tokens. O GVfs fornece o OneDrive. O Evolution Data Server e os componentes Microsoft 365 do Evolution integram e-mail, calendários e contatos. Para ler e enviar mensagens, use um cliente compatível, como o Evolution.

## Proton

O GNOME guarda um vínculo por conta. Cada serviço usa um cliente local que faz o login no Proton e gerencia as chaves. Instale e autentique apenas os clientes necessários. O RPM não inclui as pontes. A disponibilidade pode depender do plano Proton e do cliente escolhido.

| Interruptor | Configuração local | Efeito de desativar |
|---|---|---|
| Correio | [Proton Mail Bridge](https://proton.me/mail/bridge) com IMAP e SMTP em `127.0.0.1`. Confira as portas e o modo TLS no cliente. Os valores iniciais são 1143 e 1025 com STARTTLS. | Desativa a caixa postal, a identidade de envio e o transporte SMTP no Evolution. |
| Calendário | Ponte CalDAV local, como [Neutron Calendar Bridge](https://github.com/to-bi-s/neutron-calendar-bridge). Informe a URL de uma coleção de eventos. | Desativa a fonte CalDAV no Calendário. |
| Contatos | Ponte CardDAV local, como [Contacts Bridge for Proton](https://github.com/lafontaj/carddav-for-proton). Informe a URL da agenda. | Desativa a fonte CardDAV no Contatos. |
| Arquivos | [Proton Drive for Linux](https://github.com/narrrl/proton-drive-linux/blob/59de239d40578ad7249767bb99da1055b7d824d7/docs/INSTALL.md), com a conta desbloqueada e a pasta montada. | Retira a interface de arquivos do GOA. A montagem externa continua acessível. |

1. Em **Outro → Proton**, escolha **Nova conta** ou selecione o vínculo existente, inclusive os criados pela versão 0.1.0. Informe o e-mail. Se usar apenas o Drive, você pode deixar o endereço vazio para usar o informado pelo `pdfs`.
2. Ative os serviços desejados. Para Calendário e Contatos, use a URL completa da coleção, com porta entre 1024 e 65535 e caminho próprio. Por exemplo, `http://127.0.0.1:9842/cal/work/` é um endereço fictício. Use o endereço indicado pela sua ponte. Se o usuário da ponte for diferente do e-mail, preencha o campo de usuário. Não inclua senha, token ou parâmetros na URL.
3. Se escolher Arquivos, use **Abrir Proton Drive for Linux** e aguarde a montagem. O aplicativo confere a identidade e a montagem FUSE `fuse.protondrive`. O formato de referência é `pdfs --json status` da versão 4.5.0. Os executáveis `pdfs` e `pdfs-app` devem estar em `/usr/bin`, `/usr/local/bin` ou `~/.local/bin`.
4. Clique em **Salvar conta Proton**. Quando o cliente de e-mail, calendário ou contatos solicitar autenticação, informe a senha local gerada pela ponte correspondente. Nunca use a senha principal do Proton nesses campos. Confirme certificados locais com a ponte antes de confiar neles.
5. Abra **Contas online → Proton** para ligar ou desligar cada serviço. Se ainda faltar a configuração de uma ponte, o interruptor volta ao estado desligado e abre o assistente. Selecione a conta existente para completar os dados.

O Evolution Data Server mantém as fontes locais. Desligar um serviço preserva os dados offline. Trocar de endereço de ponte cria outra fonte, para evitar reutilizar senhas ou exceções de certificado em um endereço diferente. A integração gerencia apenas fontes próprias. Remover a conta desativa essas fontes e mantém as sessões externas. Encerre cada sessão no respectivo cliente.

## Compilação e testes

Use Rust 1.92 ou superior, Cargo, Clippy, rustfmt, Make, um linker, `pkg-config`, GLib/GIO, GTK 4.10 ou superior e libadwaita 1.5 ou superior com os arquivos de desenvolvimento. O alvo `check` também usa `desktop-file-validate` e `gtk4-builder-tool`.

```sh
make check
make all
```

O teste de integração requer Linux, Python com PyGObject e AT-SPI, D-Bus, Mutter com suporte a monitor virtual, a tradução `pt_BR.UTF-8`, `gio-querymodules-64` ou `gio-querymodules`, GOA, Evolution Data Server e Configurações. Execute com o usuário da sessão:

```sh
make check-session
```

O teste cria um diretório pessoal temporário, um barramento privado e uma tela virtual. Ele compara o painel original com o painel que carrega o módulo, confirma as interfaces do Microsoft 365, alterna os quatro interruptores do Proton e verifica as fontes do Evolution. Não informe credenciais reais durante o teste.

Se compilar em uma Toolbox, execute `make build-test` nela. No host, no mesmo diretório compartilhado e com o mesmo `CARGO_TARGET_DIR`, rode:

```sh
python3 -B tests/session.py --ui
python3 -B tests/session.py "${CARGO_TARGET_DIR:-target}/session-modules" --ui
python3 -B tests/session.py "${CARGO_TARGET_DIR:-target}/session-modules" --ui --drive
python3 -B tests/session.py "${CARGO_TARGET_DIR:-target}/session-modules" --ui --services
```

## Pacote para Fedora

Com `rpmbuild` instalado, execute `make rpm`. O pacote local fica em `${CARGO_TARGET_DIR:-target}/rpm/RPMS/`. O RPM instala o aplicativo em `/usr/libexec`, o lançador em `/usr/share/applications` e o provedor no diretório de módulos do GIO. Os gatilhos do pacote GLib atualizam o catálogo de módulos.

O pacote local não tem assinatura. Use o processo de assinatura e distribuição da organização antes da instalação em sistemas que exigem pacotes assinados. Após instalar, reinicie a sessão para que o serviço e as Configurações carreguem o mesmo módulo. Antes de remover o pacote, desconecte as contas Proton vinculadas ao módulo. As contas Microsoft usam o provedor nativo.

## Validação com contas de teste

Use arquivos e mensagens descartáveis. Registre o resultado de cada operação sem incluir códigos ou tokens:

1. Conecte duas contas autorizadas. Confira a identidade e os serviços de cada uma após reiniciar a sessão e após expirar o primeiro token de acesso.
2. No OneDrive e no Proton Drive, crie uma pasta, envie um arquivo, altere seu conteúdo, mova e exclua a cópia. Confira cada alteração no serviço remoto. Desative Arquivos na conta Proton e verifique se o `pdfs` mantém a montagem.
3. No Evolution, envie uma mensagem de teste com anexo, receba a resposta e mova a conversa para uma pasta.
4. Crie e edite um evento e um contato no GNOME. Verifique as alterações no Outlook e no Proton e faça o caminho inverso com cada ponte.
5. Cancele uma reconexão e confirme que os serviços anteriores continuam ativos. Remova uma conta nas Configurações e verifique se as outras foram preservadas.
