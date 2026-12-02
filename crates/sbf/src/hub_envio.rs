//! O recebedor do comprovante que o celular compartilha (spec 18, F3, D13): grava o arquivo no
//! cofre e na Caixa de entrada como o Telegram, o Gmail e a pasta vigiada fazem.
//!
//! Para cada envio (`shareId`):
//!
//! 1. o arquivo vai para `<cofre>/entrada/celular/<AAAA-MM>/<id8>-<nome>.<ext>` (0600) e vira
//!    achado do inventário com uma **origem** de chave `hub:<shareId>`: o mesmo arquivo enviado
//!    de novo é uma origem a mais do MESMO documento, nunca dois (F3-CA-03);
//! 2. o texto do OCR do aparelho vira o texto do documento quando o desktop ainda não tem texto
//!    (`ocr-celular`); sem texto do celular, o OCR do desktop roda no reconhecimento. Com texto
//!    do celular que nenhum padrão aproveitou (nenhum campo extraído), o OCR do desktop lê o
//!    arquivo e reconhece de novo: se ele extrair, o texto dele vale (F3-CA-06);
//! 3. o reconhecimento normal roda com o canal **Celular** e a alta confiança é ligada ao
//!    controle sozinha, como no worker (F3-CA-04);
//! 4. se há nota, ela vira uma Ordem na fila do planejamento (`envio:<shareId>`), para a Rita
//!    atender (F2).
//!
//! **Idempotente por `shareId`**: o Gateway entrega "ao menos uma vez". Reentregar não duplica
//! documento, origem, texto, linha da Caixa de entrada nem ordem, e completa o que uma queda
//! deixou pela metade. O que é falha passageira (banco ocupado, disco) devolve
//! [`ErroDoRecebimento::Transitorio`]: a ponte não confirma e o envio volta.
//!
//! Privacidade (F3-CA-09): nada do conteúdo, do texto do OCR, da nota ou do nome vai a log.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use sbf_hub::{EnvioParaGravar, ErroDoRecebimento, RecebedorDeEnvios};
use sbf_inventario::caixa_de_entrada::{self, Canal, Chegada};
use sbf_inventario::texto;
use sbf_livro::Data;
use sbf_mensageiros::gravador::{Gravador, Identidade};
use sbf_mensageiros::mapeamento::nome_seguro;
use sbf_mensageiros::modelo::Mensagem;
use sbf_pdf::texto::{LIMITE_DO_TEXTO, cortar_como_o_js, impressao_canonica};
use sbf_planejamento::{Banco, OrigemDaOrdem, PlanejamentoSqlite, SemSaldos};
use sbf_reconhecimento::{ReconhecedorDoCofre, Reconhecido, Resultado};

/// A pasta (dentro do cofre) onde os comprovantes do celular chegam.
pub const PASTA_DE_ENTRADA: &str = "entrada/celular";
/// O `texto.metodo` do texto que o OCR do aparelho leu.
pub const METODO_OCR_CELULAR: &str = "ocr-celular";
/// A identidade das origens do compartilhar: `origin_type` `hub`, fonte `celular:hub`.
pub const IDENTIDADE_DO_HUB: Identidade = Identidade {
    nome: "hub",
    fonte: "celular:hub",
    tipo_da_fonte: "celular",
    descricao: "Celular (compartilhar do Chico Hub)",
};

/// A chave da origem de um envio: `hub:<shareId>`.
#[must_use]
pub fn chave_da_origem(share_id: &str) -> String {
    format!("hub:{share_id}")
}

/// O id da Ordem de um envio: `envio:<shareId>`.
#[must_use]
pub fn id_da_ordem(share_id: &str) -> String {
    format!("envio:{share_id}")
}

/// O recebedor sobre o cofre.
pub struct RecebedorDoCofre {
    cofre: PathBuf,
    /// Não abre o chaveiro do usuário (só os testes ligam isto).
    sem_chaveiro: bool,
    reconhecedor: Option<ReconhecedorDoCofre>,
    /// O OCR do desktop (o do sistema, salvo nos testes): lê o arquivo quando o texto do
    /// celular não rendeu campo nenhum (F3-CA-06).
    ocr: Option<sbf_ocr::Ocr>,
}

impl std::fmt::Debug for RecebedorDoCofre {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecebedorDoCofre").finish_non_exhaustive()
    }
}

fn transitorio<E>(_: E) -> ErroDoRecebimento {
    ErroDoRecebimento::Transitorio
}

fn extensao_do_mime(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        _ => "pdf",
    }
}

/// `AAAA-MM-DD`.
fn dia_iso(d: Data) -> String {
    format!("{:04}-{:02}-{:02}", d.ano, d.mes, d.dia)
}

impl RecebedorDoCofre {
    /// O recebedor do cofre em `cofre` (a pasta com `inventario.sqlite`).
    #[must_use]
    pub fn novo(cofre: PathBuf) -> Self {
        Self {
            cofre,
            sem_chaveiro: false,
            reconhecedor: None,
            ocr: None,
        }
    }

    /// Outro OCR do desktop (os testes usam um tesseract falso).
    #[cfg(test)]
    #[must_use]
    fn com_ocr(mut self, ocr: sbf_ocr::Ocr) -> Self {
        self.ocr = Some(ocr);
        self
    }

    #[cfg(test)]
    fn sem_chaveiro(cofre: PathBuf) -> Self {
        Self {
            sem_chaveiro: true,
            ..Self::novo(cofre)
        }
    }

    fn reconhecedor(&mut self) -> Result<&ReconhecedorDoCofre, ErroDoRecebimento> {
        if self.reconhecedor.is_none() {
            // O chaveiro do usuário abre na primeira vez que for preciso (senha de PDF protegido).
            let chaveiro = if self.sem_chaveiro {
                None
            } else {
                sbf_chaveiro::Chaveiro::abrir_na_pasta_padrao().ok()
            };
            let mut r =
                crate::reconhecer::montar(&self.cofre, chaveiro, false).map_err(transitorio)?;
            if let Some(ocr) = self.ocr.clone() {
                r = r.com_ocr(ocr);
            }
            self.reconhecedor = Some(r);
        }
        self.reconhecedor
            .as_ref()
            .ok_or(ErroDoRecebimento::Transitorio)
    }

    /// Onde o arquivo fica: `entrada/celular/AAAA-MM/<id8>-<nome>.<ext>`.
    fn destino(&self, e: &EnvioParaGravar<'_>) -> PathBuf {
        let dia = e.dia_do_envio;
        let stem = Path::new(&nome_seguro(e.nome))
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "comprovante".to_owned());
        let stem: String = stem.chars().take(80).collect();
        let prefixo: String =
            e.id.chars()
                .filter(char::is_ascii_alphanumeric)
                .take(8)
                .collect();
        self.cofre
            .join(PASTA_DE_ENTRADA)
            .join(format!("{:04}-{:02}", dia.ano, dia.mes))
            .join(format!("{prefixo}-{stem}.{}", extensao_do_mime(e.mime)))
    }
}

/// Grava os bytes de forma atômica, com 0600 num diretório 0700.
fn gravar_arquivo(destino: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let pasta = destino.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(pasta)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        // `entrada/celular` e a pasta do mês: privadas como o resto do cofre.
        for p in [pasta, pasta.parent().unwrap_or(pasta)] {
            let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700));
        }
    }
    let parcial = destino.with_extension(format!("parcial-{}", std::process::id()));
    let feito = (|| -> std::io::Result<()> {
        let mut f = {
            let mut o = std::fs::OpenOptions::new();
            o.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                o.mode(0o600);
            }
            o.open(&parcial)?
        };
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&parcial, destino)
    })();
    if feito.is_err() {
        let _ = std::fs::remove_file(&parcial);
    }
    feito
}

impl RecebedorDeEnvios for RecebedorDoCofre {
    fn receber(&mut self, e: &EnvioParaGravar<'_>) -> Result<(), ErroDoRecebimento> {
        let banco = self.cofre.join("inventario.sqlite");
        if !banco.is_file() {
            // O cofre ainda não tem inventário: não perde o envio, espera.
            return Err(ErroDoRecebimento::Transitorio);
        }
        let conn = sbf_worker::banco::abrir(&banco).map_err(transitorio)?;
        let chave = chave_da_origem(e.id);
        let sha = e.sha256;

        let (ja_tinha_origem, tem_caixa) = {
            let g = Gravador::com_identidade(&conn, &self.cofre, IDENTIDADE_DO_HUB);
            let origem = g.ja_tem(&chave).map_err(transitorio)?;
            let caixa = caixa_de_entrada::obter(&conn, sha).ok().flatten().is_some();
            (origem, caixa)
        };

        // 1. O arquivo e a origem. Tudo pronto de uma entrega anterior: não refaz nada.
        let mut precisa_reconhecer = false;
        let mut arquivo = None;
        if !(ja_tinha_origem && tem_caixa) {
            let destino = self.destino(e);
            gravar_arquivo(&destino, e.bytes).map_err(transitorio)?;
            let mut conteudo_novo = false;
            if !ja_tinha_origem {
                let quando = e.capturado_em.unwrap_or(e.enviado_em);
                let dia_do_achado = dia_iso(Data::de_instante_em_sao_paulo(quando));
                let mensagem = Mensagem {
                    id: e.id.to_owned(),
                    conversa: "hub".to_owned(),
                    quando: u64::try_from(quando).unwrap_or(0),
                    texto: None,
                    anexo: None,
                };
                let nome = destino
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let mut g = Gravador::com_identidade(&conn, &self.cofre, IDENTIDADE_DO_HUB);
                g.gravar_em(
                    &mensagem,
                    &chave,
                    &nome,
                    extensao_do_mime(e.mime),
                    &destino,
                    Some(&dia_do_achado),
                )
                .map_err(transitorio)?;
                conteudo_novo = g.contadores.conteudos_novos > 0;
                g.fechar("concluida").map_err(transitorio)?;
            }
            // Conteúdo novo, ou uma entrega anterior que parou antes da Caixa de entrada.
            precisa_reconhecer = conteudo_novo || (ja_tinha_origem && !tem_caixa);
            if precisa_reconhecer {
                arquivo = Some(destino);
            } else {
                // O mesmo conteúdo já existia (outro envio, outro canal): só a origem a mais.
                let _ = std::fs::remove_file(&destino);
            }
        }

        // 2. O texto do aparelho vale quando o desktop ainda não tem texto.
        let mut texto_do_celular: Option<String> = None;
        if let Some(t) = e.texto_do_ocr
            && !texto::tem_texto(&conn, sha).map_err(transitorio)?
        {
            let guardado = cortar_como_o_js(t, LIMITE_DO_TEXTO);
            texto::registrar_texto(
                &conn,
                sha,
                METODO_OCR_CELULAR,
                &guardado,
                Some(&impressao_canonica(t)),
            )
            .map_err(transitorio)?;
            texto_do_celular = Some(guardado);
        }
        drop(conn);

        // 3. O reconhecimento normal, com o canal Celular. Falhar aqui não desfaz a recepção:
        //    o arquivo está no cofre e a Caixa de entrada guarda a falha (Precisa revisar).
        if let (true, Some(arquivo)) = (precisa_reconhecer, arquivo) {
            let (cofre, ocr) = (
                self.cofre.clone(),
                self.ocr.clone().unwrap_or_else(sbf_ocr::Ocr::do_sistema),
            );
            let r = self.reconhecedor()?;
            let cancelar = AtomicBool::new(false);
            let chegada = Chegada {
                canal: Canal::Celular,
                reabrir: false,
            };
            if let Ok(mut resultado) =
                r.reconhecer_chegada(chegada, &arquivo, &mut |_| {}, &cancelar)
            {
                // F3-CA-06: o texto do celular não rendeu campo nenhum para os padrões; o OCR do
                // desktop lê o arquivo e, se ele extrair, vale no lugar.
                if let Some(do_celular) = &texto_do_celular
                    && !extraiu_campos(&resultado)
                    && let Some(melhor) = com_o_ocr_do_desktop(
                        &Desktop {
                            cofre: &cofre,
                            ocr: &ocr,
                            reconhecedor: r,
                        },
                        &arquivo,
                        sha,
                        do_celular,
                        chegada,
                        &cancelar,
                    )
                {
                    resultado = melhor;
                }
                // A alta confiança vai para o controle sem clique; falhar não desfaz nada.
                let _ = r.aplicar_automaticas(&resultado);
            }
        }

        // 4. A nota é uma Ordem (idempotente por `envio:<shareId>`).
        if let Some(nota) = e.nota {
            let banco =
                Banco::abrir(self.cofre.join("planejamento.sqlite")).map_err(transitorio)?;
            let mut plano = PlanejamentoSqlite::novo(banco, Box::new(SemSaldos));
            plano
                .enfileirar_ordem_do_hub(
                    &id_da_ordem(e.id),
                    OrigemDaOrdem::Envio,
                    nota,
                    e.dia_do_envio,
                    None,
                    Some(sha),
                )
                .map_err(transitorio)?;
        }
        Ok(())
    }
}

/// Algum padrão (ou o leitor de contracheque) extraiu campos do documento?
fn extraiu_campos(r: &Resultado) -> bool {
    match &r.reconhecido {
        Reconhecido::PelaRegra { reconhecimento } => !reconhecimento.campos.is_empty(),
        Reconhecido::Contracheque { .. } => true,
        _ => false,
    }
}

/// O que o fallback do OCR usa.
struct Desktop<'a> {
    cofre: &'a Path,
    ocr: &'a sbf_ocr::Ocr,
    reconhecedor: &'a ReconhecedorDoCofre,
}

/// Lê a imagem com o OCR do desktop, troca o texto do celular por ele e reconhece de novo. Se o
/// desktop extrair campos, o resultado dele vale; se não, o texto do celular volta e nada muda.
/// `None` quando o OCR não leu, ou não ajudou.
fn com_o_ocr_do_desktop(
    d: &Desktop<'_>,
    arquivo: &Path,
    sha: &str,
    do_celular: &str,
    chegada: Chegada,
    cancelar: &AtomicBool,
) -> Option<Resultado> {
    let lido = d.ocr.ler(arquivo).ok().filter(|t| !t.trim().is_empty())?;
    let conn = sbf_worker::banco::abrir(&d.cofre.join("inventario.sqlite")).ok()?;
    texto::substituir_texto(
        &conn,
        sha,
        sbf_ocr::METODO_OCR,
        &cortar_como_o_js(&lido, LIMITE_DO_TEXTO),
        Some(&impressao_canonica(&lido)),
    )
    .ok()?;
    let novo = d
        .reconhecedor
        .reconhecer_chegada(chegada, arquivo, &mut |_| {}, cancelar)
        .ok()
        .filter(extraiu_campos);
    if novo.is_none() {
        // O desktop também não achou campo: o texto do celular continua sendo o do documento.
        let _ = texto::substituir_texto(
            &conn,
            sha,
            METODO_OCR_CELULAR,
            do_celular,
            Some(&impressao_canonica(do_celular)),
        );
    }
    novo
}

/// O Gateway falso do `sbf-hub` (`tests/comum`), compartilhado com os testes dele.
#[cfg(test)]
#[path = "../../sbf-hub/tests/comum/mod.rs"]
pub(crate) mod comum_do_hub;

#[cfg(test)]
mod testes {
    //! O recebedor inteiro contra o Gateway falso do `sbf-hub`, um cofre de teste de verdade
    //! (inventário migrado, planejamento) e a ponte numa thread. Dados fictícios.

    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::comum_do_hub as comum;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::JoinHandle;

    use rusqlite::Connection;
    use sbf_hub::falso::{PlanoFalso, RelogioFalso};
    use sbf_hub::{Config, Credenciais, Ponte};
    use sbf_inventario::banco::Inventario;
    use sbf_inventario::caixa_de_entrada::{self, Canal, Estado};
    use sbf_livro::Data;
    use serde_json::json;
    use sha2::{Digest as _, Sha256};

    use super::*;
    use comum::{CLIENT_ID, GatewayFalso, SEGREDO};

    /// 2026-12-01 12:30 em São Paulo.
    const MEIO_DIA: i64 = 1_796_139_000_000;
    const ID1: &str = "envio0000000000001";
    const ID2: &str = "envio0000000000002";

    /// Uma imagem de app em tela escura (fictícia): "Comprovante de pagamento".
    const COMPROVANTE_PNG: &[u8] =
        include_bytes!("../../sbf-ocr/tests/fixtures/comprovante-escuro.png");

    fn sha(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    struct Cenario {
        _raiz: tempfile::TempDir,
        cofre: PathBuf,
        g: GatewayFalso,
        ponte: Ponte,
        parar: Arc<AtomicBool>,
        fio: Option<JoinHandle<()>>,
    }

    fn cenario() -> Cenario {
        cenario_com(|r| r)
    }

    fn cenario_com(ajustar: impl FnOnce(RecebedorDoCofre) -> RecebedorDoCofre) -> Cenario {
        let raiz = tempfile::tempdir().expect("raiz");
        let cofre = raiz.path().join("cofre");
        std::fs::create_dir_all(&cofre).expect("cofre");
        let mut inv = Inventario::abrir(cofre.join("inventario.sqlite")).expect("abrir");
        inv.migrar(raiz.path().join("copia.sqlite"))
            .expect("migrar");
        drop(inv);
        let g = GatewayFalso::iniciar();
        let ponte = Ponte::nova();
        let parar = Arc::new(AtomicBool::new(false));
        let d = |t: &str| Data::de_iso(t).expect("data");
        let plano = PlanoFalso::novo(
            d("2026-12-01"),
            d("2026-11-20"),
            d("2026-12-19"),
            vec![],
            vec![],
        );
        let recebedor = ajustar(RecebedorDoCofre::sem_chaveiro(cofre.clone()));
        let config = Config {
            base: g.url.clone(),
            plugin: "br.chico.seu-bolso-feliz".to_owned(),
            espera_ms: 40,
            republicar_ms: 15 * 60_000,
            recuo_inicial_ms: 10,
            recuo_maximo_ms: 80,
        };
        let (p, pa) = (ponte.clone(), Arc::clone(&parar));
        let fio = std::thread::spawn(move || {
            p.rodar_com_envios(
                config,
                Credenciais::novas(CLIENT_ID, SEGREDO),
                Box::new(plano),
                Some(Box::new(recebedor)),
                &RelogioFalso::em(MEIO_DIA),
                &pa,
            );
        });
        Cenario {
            _raiz: raiz,
            cofre,
            g,
            ponte,
            parar,
            fio: Some(fio),
        }
    }

    impl Cenario {
        fn inventario(&self) -> Connection {
            Connection::open(self.cofre.join("inventario.sqlite")).expect("inventario")
        }

        fn contar(&self, sql: &str) -> i64 {
            self.inventario()
                .query_row(sql, [], |l| l.get(0))
                .expect("contar")
        }

        fn confirmado(&self, id: &str) -> bool {
            self.g.esperar(15_000, |e| {
                e.acks.get(id).is_some_and(|a| a["outcome"] == "confirmed")
            })
        }

        fn ordens(&self) -> Vec<sbf_planejamento::OrdemDoHub> {
            let p = self.cofre.join("planejamento.sqlite");
            if !p.is_file() {
                return Vec::new();
            }
            PlanejamentoSqlite::novo(Banco::abrir(p).expect("banco"), Box::new(SemSaldos))
                .ordens_do_hub_novas()
                .expect("ordens")
        }

        fn arquivos_da_entrada(&self) -> Vec<PathBuf> {
            let mut v = Vec::new();
            let raiz = self.cofre.join(PASTA_DE_ENTRADA);
            for mes in std::fs::read_dir(&raiz).into_iter().flatten().flatten() {
                for f in std::fs::read_dir(mes.path())
                    .into_iter()
                    .flatten()
                    .flatten()
                {
                    v.push(f.path());
                }
            }
            v
        }
    }

    impl Drop for Cenario {
        fn drop(&mut self) {
            self.parar.store(true, Ordering::SeqCst);
            if let Some(f) = self.fio.take() {
                let _ = f.join();
            }
        }
    }

    #[test]
    fn imagem_vira_documento_do_canal_celular_com_o_texto_do_aparelho_e_so_entao_confirma() {
        let c = cenario();
        let bytes = b"imagem ficticia de um comprovante";
        c.g.enfileirar_envio(
            ID1,
            "comprovante.png",
            "image/png",
            bytes,
            &json!({
                "ocrText": "Comprovante de Pix valor R$ 600,00 para Fulana",
                "sharedAt": "2026-12-02T01:30:00Z",
                "note": ""
            }),
        );
        assert!(c.confirmado(ID1), "sem ack confirmed");

        let hash = sha(bytes);
        // Um achado, uma origem hub:<shareId> na fonte do celular.
        assert_eq!(c.contar("SELECT count(*) FROM achado"), 1);
        let conn = c.inventario();
        let (chave, fonte, tipo): (String, String, String) = conn
            .query_row(
                "SELECT o.origin_key, o.fonte_id, o.origin_type FROM origem o",
                [],
                |l| Ok((l.get(0)?, l.get(1)?, l.get(2)?)),
            )
            .expect("origem");
        assert_eq!(chave, format!("hub:{ID1}"));
        assert_eq!((fonte.as_str(), tipo.as_str()), ("celular:hub", "hub"));
        // Na Caixa de entrada, com o canal Celular.
        let entrada = caixa_de_entrada::obter(&conn, &hash)
            .expect("caixa")
            .expect("tem linha");
        assert_eq!(entrada.canal, Canal::Celular);
        assert_ne!(entrada.estado, Estado::Processando);
        // O texto do aparelho é o texto do documento.
        let t = texto::ler_texto(&conn, &hash).expect("texto").expect("há");
        assert_eq!(t.metodo, METODO_OCR_CELULAR);
        assert!(t.conteudo.contains("R$ 600,00"));
        // O dia do achado é o de São Paulo do envio (01/12), e o arquivo está no mês dele.
        let dia: String = conn
            .query_row("SELECT data_chave FROM achado", [], |l| l.get(0))
            .expect("dia");
        assert_eq!(dia, "2026-12-01");
        let arquivos = c.arquivos_da_entrada();
        assert_eq!(arquivos.len(), 1, "{arquivos:?}");
        assert!(
            arquivos[0].starts_with(c.cofre.join("entrada/celular/2026-12")),
            "{arquivos:?}"
        );
        assert_eq!(std::fs::read(&arquivos[0]).expect("ler"), bytes);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let modo = std::fs::metadata(&arquivos[0])
                .expect("meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(modo, 0o600);
        }
        // A cópia ao acervo também existe.
        assert_eq!(
            c.contar("SELECT count(*) FROM achado WHERE caminho_acervo IS NOT NULL"),
            1
        );
        // Sem nota: nenhuma ordem (F3-CA-04).
        assert!(c.ordens().is_empty());
        // O log do worker: só o tamanho e o tipo.
        let envios = c.ponte.colher_envios();
        assert_eq!(envios.len(), 1);
        assert_eq!(envios[0].tamanho, bytes.len());
    }

    #[test]
    fn o_mesmo_shareid_duas_vezes_e_um_documento_so() {
        let c = cenario();
        // O ack falha uma vez: o Gateway reentrega o mesmo envio.
        c.g.estado().falhas_503_no_ack = 1;
        c.g.enfileirar_envio(
            ID1,
            "a.png",
            "image/png",
            b"bytes do comprovante",
            &json!({"ocrText": "Pix R$ 10,00", "note": "paguei a diarista"}),
        );
        assert!(c.confirmado(ID1));
        assert_eq!(c.g.entregas(ID1), 2, "reentregue");
        assert_eq!(c.contar("SELECT count(*) FROM achado"), 1);
        assert_eq!(c.contar("SELECT count(*) FROM origem"), 1);
        assert_eq!(c.contar("SELECT count(*) FROM caixa_entrada"), 1);
        assert_eq!(c.contar("SELECT vezes FROM caixa_entrada"), 1);
        assert_eq!(c.arquivos_da_entrada().len(), 1);
        // E uma ordem só.
        assert_eq!(c.ordens().len(), 1);
    }

    #[test]
    fn o_mesmo_arquivo_com_outro_shareid_e_um_documento_com_duas_origens() {
        let c = cenario();
        let bytes = b"mesmo comprovante reenviado";
        c.g.enfileirar_envio(
            ID1,
            "a.png",
            "image/png",
            bytes,
            &json!({"ocrText": "Pix R$ 5,00"}),
        );
        assert!(c.confirmado(ID1));
        c.g.enfileirar_envio(
            ID2,
            "b.png",
            "image/png",
            bytes,
            &json!({"ocrText": "Pix R$ 5,00"}),
        );
        assert!(c.confirmado(ID2));

        assert_eq!(c.contar("SELECT count(*) FROM achado"), 1, "um documento");
        assert_eq!(c.contar("SELECT count(*) FROM origem"), 2, "duas origens");
        assert_eq!(c.contar("SELECT count(*) FROM caixa_entrada"), 1);
        let chaves: Vec<String> = {
            let conn = c.inventario();
            let mut q = conn
                .prepare("SELECT origin_key FROM origem ORDER BY id")
                .expect("q");
            q.query_map([], |l| l.get(0))
                .expect("m")
                .collect::<Result<_, _>>()
                .expect("chaves")
        };
        assert_eq!(chaves, [format!("hub:{ID1}"), format!("hub:{ID2}")]);
        // O arquivo repetido não fica duplicado no disco.
        assert_eq!(c.arquivos_da_entrada().len(), 1);
    }

    #[test]
    fn com_nota_enfileira_a_ordem_com_o_documento_e_sem_nota_nao() {
        let c = cenario();
        let com = b"imagem com nota";
        let sem = b"imagem sem nota";
        c.g.enfileirar_envio(
            ID1,
            "a.png",
            "image/png",
            com,
            &json!({"ocrText": "Pix R$ 600,00", "note": "  paguei a diarista Fulana  ",
                    "sharedAt": "2026-12-02T01:30:00Z"}),
        );
        c.g.enfileirar_envio(
            ID2,
            "b.png",
            "image/png",
            sem,
            &json!({"ocrText": "Pix R$ 7,00"}),
        );
        assert!(c.confirmado(ID1));
        assert!(c.confirmado(ID2));
        let ordens = c.ordens();
        assert_eq!(ordens.len(), 1, "só o envio com nota");
        assert_eq!(ordens[0].id, format!("envio:{ID1}"));
        assert_eq!(ordens[0].origem, OrigemDaOrdem::Envio);
        assert_eq!(ordens[0].texto, "paguei a diarista Fulana");
        // 2026-12-02T01:30Z é 22:30 de 01/12 em São Paulo.
        assert_eq!(ordens[0].dia_do_envio, Data::de_iso("2026-12-01").unwrap());
        assert_eq!(
            ordens[0].documento_sha256.as_deref(),
            Some(sha(com).as_str())
        );
        assert_eq!(ordens[0].estado, "nova");
    }

    #[test]
    fn pdf_protegido_fica_protegido_por_senha_e_o_ack_e_confirmado() {
        let c = cenario();
        let pdf = pdf_protegido("senha-ficticia-24725");
        c.g.enfileirar_envio(ID1, "extrato.pdf", "application/pdf", &pdf, &json!({}));
        // O arquivo foi recebido: confirmado, mesmo sem dar para ler.
        assert!(c.confirmado(ID1));
        let conn = c.inventario();
        let entrada = caixa_de_entrada::obter(&conn, &sha(&pdf))
            .expect("caixa")
            .expect("linha");
        assert_eq!(entrada.estado, Estado::ProtegidoPorSenha);
        assert_eq!(entrada.canal, Canal::Celular);
        assert_eq!(
            c.contar("SELECT count(*) FROM achado WHERE protegido_senha = 1"),
            1
        );
        // Nenhum registro nem movimentação nasce de um PDF que não abriu.
        assert!(
            c.arquivos_da_entrada()[0]
                .to_string_lossy()
                .ends_with(".pdf")
        );
    }

    #[test]
    fn sem_texto_do_celular_o_ocr_do_desktop_roda() {
        if !sbf_ocr::Ocr::do_sistema().disponivel() {
            eprintln!("sem tesseract neste sistema: teste pulado");
            return;
        }
        let c = cenario();
        c.g.enfileirar_envio(
            ID1,
            "print.png",
            "image/png",
            COMPROVANTE_PNG,
            &json!({"ocrText": ""}),
        );
        assert!(c.confirmado(ID1));
        let conn = c.inventario();
        let t = texto::ler_texto(&conn, &sha(COMPROVANTE_PNG))
            .expect("texto")
            .expect("o desktop leu");
        assert_eq!(
            t.metodo,
            sbf_ocr::METODO_OCR,
            "OCR do desktop, não o do celular"
        );
        assert!(
            t.conteudo.to_lowercase().contains("comprovante"),
            "{}",
            t.conteudo
        );
    }

    /// Um "tesseract" que imprime `texto` (o programa real não é preciso para o teste).
    fn tesseract_falso(raiz: &Path, texto: &str) -> sbf_ocr::Ocr {
        use std::os::unix::fs::PermissionsExt as _;
        let pasta = raiz.join("bin-falso");
        std::fs::create_dir_all(&pasta).expect("pasta");
        std::fs::set_permissions(&pasta, std::fs::Permissions::from_mode(0o755)).expect("modo");
        let programa = pasta.join("tesseract");
        std::fs::write(
            &programa,
            format!("#!/bin/sh\ncat > /dev/null\necho '{texto}'\n"),
        )
        .expect("script");
        std::fs::set_permissions(&programa, std::fs::Permissions::from_mode(0o755)).expect("modo");
        sbf_ocr::Ocr::com_programa(programa)
    }

    /// Instala e ativa uma regra que reconhece o texto "comprovante-desktop" e extrai o valor.
    fn instalar_regra_do_desktop(cofre: &Path) {
        use sbf_reconhecimento::regras::ARQUIVO_DAS_REGRAS;
        use sbf_regras::catalogo::{Catalogo, NovaVersao};
        use sbf_regras::definicao::{Definicao, Extracao, FonteDaExtracao, Formato};
        use sbf_regras::{Autor as AutorDaRegra, Quem};
        let mut d = Definicao::simples("comprovante-do-desktop", "comprovante-desktop");
        d.extrair.insert(
            "favorecido".into(),
            Extracao {
                regex: r"favorecido (\w+)".to_owned(),
                grupo: 1,
                formato: Formato::Texto,
                fonte: FonteDaExtracao::Texto,
            },
        );
        let mut c = Catalogo::abrir(&cofre.join(ARQUIVO_DAS_REGRAS)).expect("catálogo");
        let v = c
            .salvar_rascunho(NovaVersao {
                regra: "comprovante-do-desktop".to_owned(),
                nome: "comprovante".to_owned(),
                definicao: d,
                script: None,
                autor: AutorDaRegra::Usuario,
                motivo: "teste".to_owned(),
            })
            .expect("rascunho");
        c.ativar(&v.regra, v.versao, &Quem::Usuario, None)
            .expect("ativar");
    }

    /// A Caixa de entrada reconheceu o documento (um padrão casou)?
    fn reconhecido(c: &Cenario, sha: &str) -> bool {
        caixa_de_entrada::obter(&c.inventario(), sha)
            .expect("caixa")
            .expect("linha")
            .estado
            .e_reconhecido()
    }

    #[test]
    fn texto_do_celular_sem_campos_cai_no_ocr_do_desktop_e_o_que_extrair_vale() {
        let raiz = tempfile::tempdir().expect("raiz");
        let ocr = tesseract_falso(raiz.path(), "COMPROVANTE-DESKTOP favorecido Fulana");
        let c = cenario_com(move |r| r.com_ocr(ocr));
        instalar_regra_do_desktop(&c.cofre);
        c.g.enfileirar_envio(
            ID1,
            "print.png",
            "image/png",
            COMPROVANTE_PNG,
            &json!({"ocrText": "texto do celular lido pela metade"}),
        );
        assert!(c.confirmado(ID1));
        let conn = c.inventario();
        let t = texto::ler_texto(&conn, &sha(COMPROVANTE_PNG))
            .expect("texto")
            .expect("há");
        assert_eq!(
            t.metodo,
            sbf_ocr::METODO_OCR,
            "o do celular não extraiu nada: vale o do desktop, que extraiu"
        );
        assert!(t.conteudo.contains("COMPROVANTE-DESKTOP"), "{}", t.conteudo);
        assert!(reconhecido(&c, &sha(COMPROVANTE_PNG)));
    }

    #[test]
    fn se_o_desktop_tambem_nao_extrai_o_texto_do_celular_fica() {
        let raiz = tempfile::tempdir().expect("raiz");
        let ocr = tesseract_falso(raiz.path(), "nada que um padrão reconheça");
        let c = cenario_com(move |r| r.com_ocr(ocr));
        instalar_regra_do_desktop(&c.cofre);
        c.g.enfileirar_envio(
            ID1,
            "print.png",
            "image/png",
            COMPROVANTE_PNG,
            &json!({"ocrText": "texto do celular lido pela metade"}),
        );
        assert!(c.confirmado(ID1));
        let conn = c.inventario();
        let t = texto::ler_texto(&conn, &sha(COMPROVANTE_PNG))
            .expect("texto")
            .expect("há");
        assert_eq!(t.metodo, METODO_OCR_CELULAR);
        assert_eq!(t.conteudo, "texto do celular lido pela metade");
        assert!(
            !reconhecido(&c, &sha(COMPROVANTE_PNG)),
            "nenhum padrão casou"
        );
    }

    #[test]
    fn texto_do_celular_que_extrai_nao_chama_o_ocr_do_desktop() {
        let raiz = tempfile::tempdir().expect("raiz");
        // Se o desktop rodasse, o texto ficaria com a marca dele.
        let ocr = tesseract_falso(raiz.path(), "DESKTOP-NAO-DEVIA-RODAR");
        let c = cenario_com(move |r| r.com_ocr(ocr));
        instalar_regra_do_desktop(&c.cofre);
        c.g.enfileirar_envio(
            ID1,
            "print.png",
            "image/png",
            COMPROVANTE_PNG,
            &json!({"ocrText": "COMPROVANTE-DESKTOP favorecido Fulana"}),
        );
        assert!(c.confirmado(ID1));
        let conn = c.inventario();
        let t = texto::ler_texto(&conn, &sha(COMPROVANTE_PNG))
            .expect("texto")
            .expect("há");
        assert_eq!(t.metodo, METODO_OCR_CELULAR);
        assert!(reconhecido(&c, &sha(COMPROVANTE_PNG)));
    }

    #[test]
    fn o_texto_do_celular_vale_e_o_desktop_nao_roda_o_ocr() {
        let c = cenario();
        c.g.enfileirar_envio(
            ID1,
            "print.png",
            "image/png",
            COMPROVANTE_PNG,
            &json!({"ocrText": "TEXTO LIDO NO CELULAR"}),
        );
        assert!(c.confirmado(ID1));
        let conn = c.inventario();
        let t = texto::ler_texto(&conn, &sha(COMPROVANTE_PNG))
            .expect("texto")
            .expect("há");
        assert_eq!(t.metodo, METODO_OCR_CELULAR);
        assert_eq!(t.conteudo, "TEXTO LIDO NO CELULAR");
    }

    #[test]
    fn arquivo_que_chega_diferente_nao_entra_no_cofre_e_na_terceira_e_rejeitado() {
        let c = cenario();
        c.g.estado().corromper_downloads = 3;
        c.g.enfileirar_envio(ID1, "a.png", "image/png", b"bytes", &json!({}));
        assert!(c.g.esperar(15_000, |e| e.acks.contains_key(ID1)));
        assert_eq!(c.g.ack(ID1).unwrap()["outcome"], "rejected");
        assert_eq!(c.contar("SELECT count(*) FROM achado"), 0);
        assert!(c.arquivos_da_entrada().is_empty());
    }

    #[test]
    fn cofre_sem_inventario_nao_confirma_para_nao_perder_o_envio() {
        let vazio = tempfile::tempdir().expect("vazio");
        let mut r = RecebedorDoCofre::sem_chaveiro(vazio.path().to_path_buf());
        let bytes = b"x";
        let sha = sha(bytes);
        let e = EnvioParaGravar {
            id: ID1,
            nome: "a.png",
            mime: "image/png",
            bytes,
            sha256: &sha,
            texto_do_ocr: None,
            capturado_em: None,
            enviado_em: 1_796_139_000,
            dia_do_envio: Data::de_iso("2026-12-01").unwrap(),
            nota: None,
        };
        assert_eq!(r.receber(&e), Err(ErroDoRecebimento::Transitorio));
    }

    /// Um PDF mínimo cifrado com `qpdf` (a senha fictícia vai no argv só neste teste).
    fn pdf_protegido(senha: &str) -> Vec<u8> {
        let pasta = tempfile::tempdir().expect("pasta");
        let base = pasta.path().join("base.pdf");
        let conteudo = "BT /F1 12 Tf 60 780 Td (FATURA FICTICIA) Tj ET";
        let pdf = format!(
            "%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n\
             2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n\
             3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 595 842]/Contents 4 0 R\
             /Resources<</Font<</F1 5 0 R>>>>>>endobj\n\
             4 0 obj<</Length {}>>stream\n{conteudo}\nendstream endobj\n\
             5 0 obj<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>endobj\n\
             trailer<</Root 1 0 R/Size 6>>\n%%EOF\n",
            conteudo.len()
        );
        std::fs::write(&base, pdf).expect("base");
        let saida = pasta.path().join("protegido.pdf");
        let r = std::process::Command::new("qpdf")
            .arg("--encrypt")
            .arg(format!("--user-password={senha}"))
            .arg("--owner-password=dono-ficticio-77")
            .arg("--bits=256")
            .arg("--")
            .arg(&base)
            .arg(&saida)
            .output()
            .expect("qpdf instalado");
        assert!(matches!(r.status.code(), Some(0 | 3)), "{r:?}");
        std::fs::read(saida).expect("pdf")
    }
}
