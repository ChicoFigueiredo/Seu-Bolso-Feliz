//! A área **Conexões** (grupo Fontes): o que alimenta o inventário por conta própria.
//!
//! Uma **aba por tipo de conexão**, e a janela lembra a última escolhida
//! ([`Conexoes::aba_guardada`]). O título da aba leva um ponto de estado (ok, atenção ou
//! desligado).
//!
//! - **Telegram** (a conta do usuário, só leitura): o estado (conectado ou precisa entrar), a
//!   última coleta e quantos arquivos entraram, com **Coletar agora**. A lista mostra **só as
//!   conversas seguidas** (com × para deixar de seguir); acima dela, um campo de busca com no
//!   máximo [`SUGESTOES_NO_COMBO`] sugestões entre as conversas da conta e o botão Adicionar. O
//!   login é no terminal (`sbf telegram entrar`): a janela só avisa. A coleta roda numa thread;
//!   a interface só espia o canal.
//! - **E-mail** ([`crate::email_ui`]): as contas (Gmail; o Outlook está em breve), com Entrar,
//!   Sair, rótulos seguidos e credenciais do aplicativo.
//! - **Chico Hub** (spec 18): o estado da ponte do worker (Desligada, Ok ou Atenção), a última Tela
//!   publicada e quantas ações do celular foram aplicadas. Só lê `worker.json` e
//!   `worker-estado.json`; quem liga é `hub.ativo` e a credencial, `sbf hub credencial`.
//! - **Pluggy** e **pastas do worker**: só o estado, lido do que já existe no inventário e em
//!   `worker.json` (nada é consultado na rede).

use bancada_casca::Tom;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use egui::{RichText, ScrollArea, Ui};
use rusqlite::{Connection, OpenFlags};
use sbf_chaveiro::Chaveiro;
use sbf_telegram::config::{ARQUIVO_DA_CONFIG, Config};
use sbf_telegram::modelo::Conversa;
use sbf_telegram::painel::{Painel, Situacao};

use crate::email_ui::EmailUi;
use crate::{componentes, tema};

/// Quantas sugestões o campo de busca das conversas mostra.
pub const SUGESTOES_NO_COMBO: usize = 8;

/// A bolinha do título da aba.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PontoDeEstado {
    /// Funcionando.
    Ok,
    /// Pede atenção (precisa entrar, venceu, falhou).
    Atencao,
    /// Desligado ou sem nada configurado.
    Desligado,
}

/// Desenha a bolinha de estado.
pub fn ponto(ui: &mut Ui, p: PontoDeEstado) {
    let c = tema::paleta(ui.ctx());
    let cor = match p {
        PontoDeEstado::Ok => c.sucesso,
        PontoDeEstado::Atencao => c.aviso,
        PontoDeEstado::Desligado => c.tinta_suave,
    };
    ui.label(RichText::new("●").color(cor).size(12.0));
}

/// As abas da área.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AbaDeConexoes {
    /// A conta do Telegram.
    #[default]
    Telegram,
    /// As contas de e-mail.
    Email,
    /// Pluggy e bancos.
    Pluggy,
    /// As pastas do worker.
    Pastas,
    /// Os provedores de IA de Rita (spec 15).
    Ia,
    /// A ponte com o Chico Hub (spec 18).
    Hub,
}

impl AbaDeConexoes {
    const TODAS: [Self; 6] = [
        Self::Telegram,
        Self::Email,
        Self::Pluggy,
        Self::Pastas,
        Self::Ia,
        Self::Hub,
    ];

    /// O nome guardado nas preferências.
    #[must_use]
    pub const fn chave(self) -> &'static str {
        match self {
            Self::Telegram => "telegram",
            Self::Email => "email",
            Self::Pluggy => "pluggy",
            Self::Pastas => "pastas",
            Self::Ia => "ia",
            Self::Hub => "hub",
        }
    }

    /// O nome na aba.
    #[must_use]
    pub const fn titulo(self) -> &'static str {
        match self {
            Self::Telegram => "Telegram",
            Self::Email => "E-mail",
            Self::Pluggy => "Pluggy e bancos",
            Self::Pastas => "Pastas vigiadas",
            Self::Ia => "IA",
            Self::Hub => "Chico Hub",
        }
    }

    /// Da chave guardada; valor desconhecido vale o padrão.
    #[must_use]
    pub fn de_chave(c: &str) -> Self {
        Self::TODAS
            .into_iter()
            .find(|a| a.chave() == c)
            .unwrap_or_default()
    }
}

/// O que a aba do Chico Hub mostra: `hub.ativo` do `worker.json` e o estado que a ponte deixou em
/// `worker-estado.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LeituraDoHub {
    /// `hub.ativo` está ligado em `worker.json`.
    pub ativo: bool,
    /// O worker está rodando agora.
    pub worker_rodando: bool,
    /// O estado da ponte, se o worker o escreveu.
    pub estado: Option<sbf_hub::EstadoDaPonte>,
}

impl LeituraDoHub {
    /// Lê da pasta de dados do app. `agora_s` e `agora_ms` são o relógio do sistema.
    #[must_use]
    pub fn ler(dados: &Path, agora_s: u64) -> Self {
        let ativo = sbf_worker::config::Config::carregar(&dados.join("worker.json"))
            .is_ok_and(|c| c.hub.ativo);
        let worker = sbf_worker::estado::EstadoDoWorker::ler(&dados.join("worker-estado.json"));
        Self {
            ativo,
            worker_rodando: worker.as_ref().is_some_and(|e| e.rodando(agora_s)),
            estado: worker.and_then(|e| e.hub),
        }
    }

    /// A bolinha da aba: Ok com a ponte conectada, Atenção quando está ligada mas não funciona
    /// (worker parado, desconectada, conectando), Desligado quando `hub.ativo` está desligado.
    #[must_use]
    pub fn ponto(&self) -> PontoDeEstado {
        use sbf_hub::EstadoDaPonte as E;
        if !self.ativo {
            return PontoDeEstado::Desligado;
        }
        match (&self.estado, self.worker_rodando) {
            (Some(E::Conectada { .. }), true) => PontoDeEstado::Ok,
            _ => PontoDeEstado::Atencao,
        }
    }

    /// O rótulo curto do estado.
    #[must_use]
    pub fn rotulo(&self) -> &'static str {
        match self.ponto() {
            PontoDeEstado::Ok => "Ok",
            PontoDeEstado::Atencao => "Atenção",
            PontoDeEstado::Desligado => "Desligada",
        }
    }
}

/// As conversas da conta que casam com o digitado (sem diferenciar maiúsculas), sem as já
/// seguidas, no máximo `limite`.
#[must_use]
pub fn sugestoes_de_conversas<'a>(
    conhecidas: &'a [Conversa],
    seguidas: &[sbf_telegram::painel::Seguida],
    digitado: &str,
    limite: usize,
) -> Vec<&'a Conversa> {
    let d = digitado.trim().to_lowercase();
    conhecidas
        .iter()
        .filter(|c| !seguidas.iter().any(|s| s.conversa.id == c.id))
        .filter(|c| d.is_empty() || c.nome.to_lowercase().contains(&d))
        .take(limite)
        .collect()
}

/// Quem coleta o Telegram de verdade. O `sbf` o monta (precisa do reconhecimento e do
/// chaveiro); a janela só o chama numa thread.
pub trait ColetaDoTelegram: Send + Sync {
    /// Coleta todas as conversas seguidas e devolve o resumo em texto (sem conteúdo).
    ///
    /// # Errors
    /// O motivo, em texto curto, para mostrar na janela.
    fn coletar(&self) -> Result<String, String>;
}

/// Uma linha de estado de uma fonte (Pluggy ou pasta).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinhaDeFonte {
    /// O nome.
    pub nome: String,
    /// O que a fonte é (descrição, ou a pasta).
    pub detalhe: String,
    /// A última varredura concluída (ISO 8601 UTC).
    pub ultima: Option<String>,
    /// Quantos itens o inventário guarda dela.
    pub itens: i64,
}

#[derive(Debug, Clone)]
struct Ambiente {
    cofre: PathBuf,
    dados: PathBuf,
}

/// O estado da área.
#[derive(Default)]
pub struct Conexoes {
    amb: Option<Ambiente>,
    chaveiro: Option<Chaveiro>,
    coleta: Option<Arc<dyn ColetaDoTelegram>>,
    painel: Option<Painel>,
    aba: AbaDeConexoes,
    /// A aba E-mail.
    pub email: EmailUi,
    /// A aba IA: os provedores de Rita.
    pub ia: crate::ia_ui::IaUi,
    escolhida: Option<Conversa>,
    pluggy: Vec<LinhaDeFonte>,
    pastas: Vec<LinhaDeFonte>,
    hub: LeituraDoHub,
    lido_em: Option<Instant>,
    fontes_lidas_em: Option<Instant>,
    coletando: Option<Receiver<Result<String, String>>>,
    aviso: Option<(String, bool)>,
    filtro: String,
}

impl std::fmt::Debug for Conexoes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Conexoes")
            .field("ligada", &self.amb.is_some())
            .finish_non_exhaustive()
    }
}

fn so_leitura(cofre: &Path) -> Option<Connection> {
    let c = Connection::open_with_flags(
        cofre.join("inventario.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    c.busy_timeout(Duration::from_secs(2)).ok()?;
    Some(c)
}

fn ultima_varredura(c: &Connection, fonte: &str) -> Option<String> {
    c.query_row(
        "SELECT max(concluida_em) FROM varredura WHERE fonte_id = ?1 AND status = 'concluida'",
        [fonte],
        |l| l.get::<_, Option<String>>(0),
    )
    .ok()
    .flatten()
}

/// As conexões do inventário (Pluggy e outras de banco): fonte, última varredura e registros.
#[must_use]
pub fn ler_conexoes(cofre: &Path) -> Vec<LinhaDeFonte> {
    let Some(c) = so_leitura(cofre) else {
        return Vec::new();
    };
    let Ok(mut q) =
        c.prepare("SELECT id, descricao FROM fonte WHERE tipo IN ('conexao', 'banco') ORDER BY id")
    else {
        return Vec::new();
    };
    let fontes: Vec<(String, String)> = q
        .query_map([], |l| Ok((l.get(0)?, l.get(1)?)))
        .map(|r| r.flatten().collect())
        .unwrap_or_default();
    fontes
        .into_iter()
        .map(|(id, descricao)| {
            let itens = c
                .query_row(
                    "SELECT count(*) FROM registro WHERE fonte_id = ?1",
                    [&id],
                    |l| l.get(0),
                )
                .unwrap_or(0);
            LinhaDeFonte {
                nome: id.clone(),
                detalhe: descricao,
                ultima: ultima_varredura(&c, &id),
                itens,
            }
        })
        .collect()
}

/// As pastas que o worker vigia (`worker.json`), com a última varredura e as origens.
#[must_use]
pub fn ler_pastas(dados: &Path, cofre: &Path) -> Vec<LinhaDeFonte> {
    let Ok(config) = sbf_worker::config::Config::carregar(&dados.join("worker.json")) else {
        return Vec::new();
    };
    let conexao = so_leitura(cofre);
    config
        .pastas
        .into_iter()
        .map(|p| {
            let (ultima, itens) = conexao.as_ref().map_or((None, 0), |c| {
                (
                    ultima_varredura(c, &p.fonte),
                    c.query_row(
                        "SELECT count(*) FROM origem WHERE fonte_id = ?1",
                        [&p.fonte],
                        |l| l.get(0),
                    )
                    .unwrap_or(0),
                )
            });
            LinhaDeFonte {
                nome: p.fonte,
                detalhe: p.raiz.to_string_lossy().into_owned(),
                ultima,
                itens,
            }
        })
        .collect()
}

/// `2026-11-18T10:03:55.123Z` vira `2026-11-18 10:03` (UTC).
pub(crate) fn data_curta(iso: &str) -> String {
    iso.get(..16)
        .map_or_else(|| iso.to_owned(), |s| s.replace('T', " "))
}

impl Conexoes {
    /// Liga a área ao inventário de verdade. `coleta` é o coletor do Telegram.
    pub fn ligar(
        &mut self,
        cofre: PathBuf,
        dados: PathBuf,
        chaveiro: Option<Chaveiro>,
        coleta: Arc<dyn ColetaDoTelegram>,
    ) {
        self.email
            .ligar(cofre.clone(), dados.clone(), chaveiro.clone());
        self.amb = Some(Ambiente { cofre, dados });
        self.chaveiro = chaveiro;
        self.coleta = Some(coleta);
    }

    fn reler(&mut self) {
        let Some(a) = self.amb.clone() else {
            return;
        };
        self.painel = Some(Painel::ler(&a.dados, self.chaveiro.as_ref()));
        self.lido_em = Some(Instant::now());
        if self
            .fontes_lidas_em
            .is_none_or(|t| t.elapsed() > Duration::from_secs(5))
        {
            self.pluggy = ler_conexoes(&a.cofre);
            self.pastas = ler_pastas(&a.dados, &a.cofre);
            self.hub = LeituraDoHub::ler(&a.dados, agora_em_segundos());
            self.fontes_lidas_em = Some(Instant::now());
        }
    }

    /// Segue ou deixa uma conversa (escreve `telegram.json`).
    pub fn alternar_seguida(&mut self, conversa: &Conversa, seguir: bool) {
        let Some(a) = &self.amb else {
            return;
        };
        let arquivo = a.dados.join(ARQUIVO_DA_CONFIG);
        let r = Config::carregar(&arquivo).and_then(|mut c| {
            if seguir {
                c.seguir(conversa);
            } else {
                c.deixar(&conversa.id);
            }
            c.salvar(&arquivo)
        });
        match r {
            Ok(()) => self.lido_em = None,
            Err(e) => self.aviso = Some((format!("Não deu para guardar a escolha: {e}"), true)),
        }
    }

    fn coletar_agora(&mut self) {
        let Some(c) = self.coleta.clone() else {
            return;
        };
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(c.coletar());
        });
        self.coletando = Some(rx);
        self.aviso = None;
    }

    fn espiar(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.coletando {
            match rx.try_recv() {
                Ok(r) => {
                    self.coletando = None;
                    self.aviso = Some(match r {
                        Ok(t) => (format!("Coleta do Telegram: {t}"), false),
                        Err(e) => (format!("A coleta do Telegram não terminou: {e}"), true),
                    });
                    self.lido_em = None;
                    self.fontes_lidas_em = None;
                }
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(300)),
                Err(TryRecvError::Disconnected) => self.coletando = None,
            }
        }
    }

    /// A área Conexões.
    pub fn area(&mut self, ui: &mut Ui) {
        let p = tema::paleta(ui.ctx());
        componentes::titulo(ui, "Conexões", 20.0);
        if self.amb.is_none() {
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "As conexões só existem no inventário de verdade (fora da demonstração).",
                )
                .color(p.tinta_suave),
            );
            return;
        }
        self.espiar(ui.ctx());
        if self
            .lido_em
            .is_none_or(|t| t.elapsed() > Duration::from_secs(1))
        {
            self.reler();
        }
        ui.ctx().request_repaint_after(Duration::from_millis(1000));
        ui.label(
            RichText::new("O que alimenta o inventário por conta própria. Uma aba por tipo de conexão; os segredos ficam no chaveiro e nunca aparecem aqui.")
                .size(12.5)
                .color(p.tinta_suave),
        );
        ui.add_space(6.0);
        self.abas(ui);
        ui.add_space(6.0);
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some((t, erro)) = &self.aviso {
                    if *erro {
                        componentes::aviso(ui, "error", t, Tom::Perigo);
                    } else {
                        componentes::aviso(ui, "help", t, Tom::Info);
                    }
                    ui.add_space(6.0);
                }
                match self.aba {
                    AbaDeConexoes::Telegram => self.telegram_ui(ui),
                    AbaDeConexoes::Email => self.email.desenhar(ui),
                    AbaDeConexoes::Pluggy => fontes_ui(
                        ui,
                        "Pluggy e bancos",
                        "account_balance",
                        &self.pluggy,
                        "Nenhuma conexão no inventário ainda.",
                    ),
                    AbaDeConexoes::Pastas => fontes_ui(
                        ui,
                        "Pastas do worker",
                        "folder",
                        &self.pastas,
                        "O worker não vigia nenhuma pasta (Opções › Worker).",
                    ),
                    AbaDeConexoes::Ia => self.ia.desenhar(ui),
                    AbaDeConexoes::Hub => hub_ui(ui, &self.hub),
                }
            });
    }

    /// A aba escolhida, para as preferências da janela.
    #[must_use]
    pub fn aba_guardada(&self) -> &'static str {
        self.aba.chave()
    }

    /// Restaura a aba guardada (valor desconhecido vale Telegram).
    pub fn definir_aba(&mut self, chave: &str) {
        self.aba = AbaDeConexoes::de_chave(chave);
    }

    /// O ponto de estado de cada aba.
    #[must_use]
    pub fn ponto_da_aba(&self, aba: AbaDeConexoes) -> PontoDeEstado {
        match aba {
            AbaDeConexoes::Telegram => match self.painel.as_ref().map(|p| p.situacao) {
                Some(Situacao::Conectado) => PontoDeEstado::Ok,
                Some(Situacao::PrecisaEntrar) => PontoDeEstado::Atencao,
                _ => PontoDeEstado::Desligado,
            },
            AbaDeConexoes::Email => self.email.ponto_da_aba(),
            AbaDeConexoes::Pluggy => {
                if self.pluggy.iter().any(|l| l.ultima.is_some()) {
                    PontoDeEstado::Ok
                } else {
                    PontoDeEstado::Desligado
                }
            }
            AbaDeConexoes::Pastas => {
                if self.pastas.is_empty() {
                    PontoDeEstado::Desligado
                } else {
                    PontoDeEstado::Ok
                }
            }
            AbaDeConexoes::Ia => self.ia.ponto(),
            AbaDeConexoes::Hub => self.hub.ponto(),
        }
    }

    fn abas(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            for aba in AbaDeConexoes::TODAS {
                let pt = self.ponto_da_aba(aba);
                ponto(ui, pt);
                if ui
                    .selectable_label(self.aba == aba, RichText::new(aba.titulo()).strong())
                    .clicked()
                {
                    self.aba = aba;
                }
                ui.add_space(8.0);
            }
        });
        ui.separator();
    }

    /// Adiciona a conversa escolhida às seguidas (o campo de busca volta ao vazio).
    pub fn adicionar_conversa(&mut self, conversa: &Conversa) {
        self.alternar_seguida(conversa, true);
        self.filtro.clear();
        self.escolhida = None;
    }

    fn telegram_ui(&mut self, ui: &mut Ui) {
        let p = tema::paleta(ui.ctx());
        let Some(painel) = self.painel.clone() else {
            return;
        };
        let mut seguir_ou_deixar: Option<(Conversa, bool)> = None;
        let mut coletar = false;
        let mut adicionar: Option<Conversa> = None;
        componentes::cartao(ui, |ui| {
            ui.horizontal(|ui| {
                componentes::titulo(ui, "Telegram", 16.0);
                let (fundo, cor) = match painel.situacao {
                    Situacao::Conectado => (p.sucesso_sutil, p.sucesso),
                    Situacao::PrecisaEntrar => (p.aviso_sutil, p.aviso),
                    Situacao::Desconhecida => (p.superficie_3, p.tinta_suave),
                };
                componentes::selo(ui, painel.situacao.rotulo(), fundo, cor);
                componentes::selo(ui, "só leitura", p.superficie_3, p.tinta_suave);
            });
            ui.label(
                RichText::new("A sua conta, como um aplicativo conectado. Só lê: baixa fotos, documentos e PDFs das conversas que você seguir para `entrada/telegram/` e os reconhece. Nunca envia, apaga nem marca como lido.")
                    .size(12.0)
                    .color(p.tinta_suave),
            );
            if painel.situacao == Situacao::PrecisaEntrar {
                ui.add_space(4.0);
                componentes::aviso(
                    ui,
                    "terminal",
                    "Rode `sbf telegram entrar` no terminal (número, código do app e, se houver, a senha de duas etapas).",
                    Tom::Aviso,
                );
            }
            ui.add_space(4.0);
            egui::Grid::new("telegram-resumo")
                .num_columns(2)
                .spacing([16.0, 4.0])
                .show(ui, |ui| {
                    let linha = |ui: &mut Ui, a: &str, b: String| {
                        ui.label(RichText::new(a).color(p.tinta_suave));
                        ui.label(b);
                        ui.end_row();
                    };
                    linha(ui, "Conversas seguidas", painel.seguidas.len().to_string());
                    linha(
                        ui,
                        "Última coleta",
                        painel
                            .ultima_coleta
                            .as_deref()
                            .map_or_else(|| "nunca".to_owned(), data_curta),
                    );
                    linha(ui, "Arquivos que entraram", painel.arquivos.to_string());
                    if let Some(e) = &painel.ultimo_erro {
                        linha(ui, "Último problema", e.clone());
                    }
                });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let pode = self.coletando.is_none()
                    && !painel.seguidas.is_empty()
                    && painel.situacao != Situacao::PrecisaEntrar;
                if ui
                    .add_enabled(pode, egui::Button::new("Coletar agora"))
                    .on_disabled_hover_text(
                        "Precisa de uma conversa seguida e da sessão (sbf telegram entrar).",
                    )
                    .clicked()
                {
                    coletar = true;
                }
                if self.coletando.is_some() {
                    ui.spinner();
                    ui.label(RichText::new("coletando…").color(p.tinta_suave));
                }
            });
            ui.add_space(6.0);
            componentes::rotulo_de_secao(ui, "Adicionar conversa");
            if painel.conhecidas.is_empty() {
                ui.label(
                    RichText::new("Rode `sbf telegram conversas` no terminal para listar as conversas da conta; elas aparecem aqui para você escolher.")
                        .color(p.tinta_suave),
                );
            } else {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.filtro)
                            .hint_text("Digite o nome da conversa")
                            .desired_width(280.0),
                    );
                    if ui
                        .add_enabled(self.escolhida.is_some(), egui::Button::new("Adicionar"))
                        .clicked()
                    {
                        adicionar = self.escolhida.clone();
                    }
                });
                if !self.filtro.trim().is_empty() {
                    for c in sugestoes_de_conversas(
                        &painel.conhecidas,
                        &painel.seguidas,
                        &self.filtro,
                        SUGESTOES_NO_COMBO,
                    ) {
                        let marcada = self.escolhida.as_ref().is_some_and(|e| e.id == c.id);
                        ui.horizontal(|ui| {
                            if ui.selectable_label(marcada, &c.nome).clicked() {
                                self.filtro.clone_from(&c.nome);
                                self.escolhida = Some(c.clone());
                            }
                            componentes::selo(ui, c.tipo.rotulo(), p.superficie_3, p.tinta_suave);
                        });
                    }
                }
            }
            ui.add_space(6.0);
            componentes::rotulo_de_secao(ui, "Conversas seguidas");
            if painel.seguidas.is_empty() {
                ui.label(
                    RichText::new("Nenhuma conversa seguida: nada é coletado do Telegram.")
                        .color(p.tinta_suave),
                );
            }
            for s in &painel.seguidas {
                ui.horizontal(|ui| {
                    if ui
                        .small_button("×")
                        .on_hover_text("Deixar de seguir")
                        .clicked()
                    {
                        seguir_ou_deixar = Some((s.conversa.clone(), false));
                    }
                    ui.label(&s.conversa.nome);
                    componentes::selo(ui, s.conversa.tipo.rotulo(), p.superficie_3, p.tinta_suave);
                    ui.label(
                        RichText::new(format!(
                            "{} arquivo(s){}",
                            s.arquivos,
                            s.ultima_coleta
                                .as_deref()
                                .map(|u| format!(" · última coleta {}", data_curta(u)))
                                .unwrap_or_default()
                        ))
                        .size(12.0)
                        .color(p.tinta_suave),
                    );
                });
            }
        });
        if let Some((c, seguir)) = seguir_ou_deixar {
            self.alternar_seguida(&c, seguir);
        }
        if let Some(c) = adicionar {
            self.adicionar_conversa(&c);
        }
        if coletar {
            self.coletar_agora();
        }
    }
}

fn agora_em_segundos() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A aba Chico Hub: estado, última Tela publicada e ações aplicadas.
fn hub_ui(ui: &mut Ui, h: &LeituraDoHub) {
    let p = tema::paleta(ui.ctx());
    componentes::cartao(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(crate::icones::icone_cor(
                "account_balance_wallet",
                18.0,
                p.tinta,
            ));
            componentes::titulo(ui, "Chico Hub", 16.0);
            componentes::selo(ui, "só estado", p.superficie_3, p.tinta_suave);
        });
        ui.horizontal(|ui| {
            ponto(ui, h.ponto());
            ui.label(RichText::new(h.rotulo()).strong());
        });
        let agora_ms = i64::try_from(agora_em_segundos()).unwrap_or(0) * 1000;
        let frase = match (&h.estado, h.ativo) {
            (_, false) => "A ponte está desligada (hub.ativo = false em worker.json).".to_owned(),
            (_, true) if !h.worker_rodando => {
                "O worker está parado: a ponte só roda com ele.".to_owned()
            }
            (Some(e), true) => e.frase(agora_ms),
            (None, true) => "Sem estado ainda: o worker acabou de subir.".to_owned(),
        };
        ui.label(RichText::new(frase).color(p.tinta_suave));
        ui.label(
            RichText::new("Para ligar: hub.ativo em worker.json e a credencial no chaveiro (sbf hub credencial). O que se faz no celular com o computador desligado espera e é aplicado quando ele volta.")
                .size(12.0)
                .color(p.tinta_suave),
        );
    });
}

fn fontes_ui(ui: &mut Ui, titulo: &str, icone: &str, linhas: &[LinhaDeFonte], vazio: &str) {
    let p = tema::paleta(ui.ctx());
    componentes::cartao(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(crate::icones::icone_cor(icone, 18.0, p.tinta));
            componentes::titulo(ui, titulo, 16.0);
            componentes::selo(ui, "só estado", p.superficie_3, p.tinta_suave);
        });
        if linhas.is_empty() {
            ui.label(RichText::new(vazio).color(p.tinta_suave));
            return;
        }
        for l in linhas {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&l.nome).strong());
                ui.label(RichText::new(&l.detalhe).color(p.tinta_suave));
                ui.label(
                    RichText::new(format!(
                        "· {} item(ns) · última varredura {}",
                        l.itens,
                        l.ultima
                            .as_deref()
                            .map_or_else(|| "nunca".to_owned(), data_curta)
                    ))
                    .size(12.0)
                    .color(p.tinta_suave),
                );
            });
        }
    });
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod testes {
    use super::*;
    use sbf_telegram::modelo::Tipo;

    const SQL_BASE: &str = include_str!("../../sbf-inventario/sql/0001-base-bun-v2.sql");

    fn conversa(id: &str) -> Conversa {
        Conversa {
            id: id.into(),
            nome: format!("Conversa {id}"),
            tipo: Tipo::Grupo,
        }
    }

    struct Falsa;
    impl ColetaDoTelegram for Falsa {
        fn coletar(&self) -> Result<String, String> {
            Ok("ok".into())
        }
    }

    #[test]
    fn data_curta_corta_em_minutos() {
        assert_eq!(data_curta("2026-11-18T10:03:55.123Z"), "2026-11-18 10:03");
        assert_eq!(data_curta("curta"), "curta");
    }

    #[test]
    fn seguir_e_deixar_escrevem_o_telegram_json() {
        let d = tempfile::tempdir().unwrap();
        let mut c = Conexoes::default();
        c.ligar(
            d.path().join("cofre"),
            d.path().to_path_buf(),
            None,
            Arc::new(Falsa),
        );
        c.alternar_seguida(&conversa("-1"), true);
        c.alternar_seguida(&conversa("-2"), true);
        c.alternar_seguida(&conversa("-1"), false);
        let cfg = Config::carregar(&d.path().join(ARQUIVO_DA_CONFIG)).unwrap();
        assert!(!cfg.segue("-1") && cfg.segue("-2"));
        assert!(c.aviso.is_none());
    }

    #[test]
    fn le_pluggy_e_pastas_so_do_que_existe() {
        let d = tempfile::tempdir().unwrap();
        let cofre = d.path().join("cofre");
        std::fs::create_dir_all(&cofre).unwrap();
        // Sem inventário nem worker.json: nada, sem erro.
        assert!(ler_conexoes(&cofre).is_empty());
        assert!(ler_pastas(d.path(), &cofre).is_empty());

        let conn = Connection::open(cofre.join("inventario.sqlite")).unwrap();
        conn.execute_batch(SQL_BASE).unwrap();
        conn.execute(
            "INSERT INTO fonte (id, tipo, descricao) VALUES ('conexao:pluggy', 'conexao', 'Pluggy (Open Finance)')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO fonte (id, tipo, descricao) VALUES ('disco:docs', 'disco', 'Documentos')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO varredura (fonte_id, etapa, escopo, responsavel, status, concluida_em)
             VALUES ('conexao:pluggy', 'E2', 'x', 'teste', 'concluida', '2026-11-18T09:00:00.000Z')",
            [],
        )
        .unwrap();
        drop(conn);
        let l = ler_conexoes(&cofre);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].nome, "conexao:pluggy");
        assert_eq!(l[0].ultima.as_deref(), Some("2026-11-18T09:00:00.000Z"));
        assert_eq!(l[0].itens, 0);

        std::fs::write(
            d.path().join("worker.json"),
            r#"{"pastas": [{"fonte": "disco:docs", "raiz": "/tmp/docs"}]}"#,
        )
        .unwrap();
        let p = ler_pastas(d.path(), &cofre);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].detalhe, "/tmp/docs");
        assert_eq!(p[0].ultima, None);
    }

    fn seguida(c: &Conversa) -> sbf_telegram::painel::Seguida {
        sbf_telegram::painel::Seguida {
            conversa: c.clone(),
            arquivos: 0,
            ultima_coleta: None,
        }
    }

    #[test]
    fn o_combo_filtra_pelo_nome_limita_e_esconde_as_ja_seguidas() {
        let todas: Vec<Conversa> = (0..30)
            .map(|i| Conversa {
                id: format!("-{i}"),
                nome: format!("Ofertas {i}"),
                tipo: Tipo::Grupo,
            })
            .chain([conversa("-100")])
            .collect();
        assert_eq!(
            sugestoes_de_conversas(&todas, &[], "", SUGESTOES_NO_COMBO).len(),
            SUGESTOES_NO_COMBO
        );
        assert_eq!(
            sugestoes_de_conversas(&todas, &[], "OFERTAS 2", 50).len(),
            11,
            "sem diferenciar maiúsculas"
        );
        let seguidas = vec![seguida(&todas[2])];
        let s = sugestoes_de_conversas(&todas, &seguidas, "ofertas 2", 50);
        assert!(s.iter().all(|c| c.id != "-2"));
        assert_eq!(s.len(), 10);
        assert!(sugestoes_de_conversas(&todas, &[], "nada disso", 8).is_empty());
    }

    #[test]
    fn adicionar_e_remover_conversa_mexem_so_na_lista_seguida() {
        let d = tempfile::tempdir().unwrap();
        let mut c = Conexoes::default();
        c.ligar(
            d.path().join("cofre"),
            d.path().to_path_buf(),
            None,
            Arc::new(Falsa),
        );
        c.filtro = "Conversa".into();
        c.escolhida = Some(conversa("-1"));
        c.adicionar_conversa(&conversa("-1"));
        assert!(
            c.filtro.is_empty() && c.escolhida.is_none(),
            "o campo limpa"
        );
        c.adicionar_conversa(&conversa("-2"));
        c.alternar_seguida(&conversa("-1"), false);
        let cfg = Config::carregar(&d.path().join(ARQUIVO_DA_CONFIG)).unwrap();
        assert!(!cfg.segue("-1") && cfg.segue("-2"));
        assert_eq!(cfg.seguidas.len(), 1);
    }

    #[test]
    fn a_aba_do_hub_le_o_worker_e_distingue_desligada_ok_e_atencao() {
        use sbf_hub::EstadoDaPonte as E;
        let d = tempfile::tempdir().unwrap();
        // Sem arquivo nenhum: desligada.
        let h = LeituraDoHub::ler(d.path(), 1_000);
        assert_eq!(
            (h.ponto(), h.rotulo()),
            (PontoDeEstado::Desligado, "Desligada")
        );

        // Ligada em worker.json, worker rodando e ponte conectada: Ok.
        std::fs::write(d.path().join("worker.json"), r#"{"hub": {"ativo": true}}"#).unwrap();
        let rodando = sbf_worker::estado::EstadoDoWorker {
            pid: std::process::id(),
            atualizado_em: 1_000,
            hub: Some(E::Conectada {
                ultima_tela_em: Some(5),
                acoes_aplicadas: 2,
            }),
            ..sbf_worker::estado::EstadoDoWorker::default()
        };
        std::fs::write(
            d.path().join("worker-estado.json"),
            serde_json::to_vec(&rodando).unwrap(),
        )
        .unwrap();
        let h = LeituraDoHub::ler(d.path(), 1_010);
        assert_eq!((h.ponto(), h.rotulo()), (PontoDeEstado::Ok, "Ok"));

        // Ponte desconectada: Atenção.
        let caida = sbf_worker::estado::EstadoDoWorker {
            hub: Some(E::Desconectada {
                motivo: "credencial recusada".into(),
            }),
            ..rodando.clone()
        };
        std::fs::write(
            d.path().join("worker-estado.json"),
            serde_json::to_vec(&caida).unwrap(),
        )
        .unwrap();
        assert_eq!(LeituraDoHub::ler(d.path(), 1_010).rotulo(), "Atenção");

        // Worker parado (estado velho): Atenção, mesmo com a ponte "conectada" no arquivo.
        std::fs::write(
            d.path().join("worker-estado.json"),
            serde_json::to_vec(&rodando).unwrap(),
        )
        .unwrap();
        assert_eq!(LeituraDoHub::ler(d.path(), 9_999).rotulo(), "Atenção");
    }

    #[test]
    fn a_aba_lembrada_vai_e_volta_e_a_desconhecida_vale_telegram() {
        let mut c = Conexoes::default();
        assert_eq!(c.aba_guardada(), "telegram");
        c.definir_aba("email");
        assert_eq!(c.aba_guardada(), "email");
        c.definir_aba("pastas");
        assert_eq!(c.aba_guardada(), "pastas");
        c.definir_aba("nao-existe");
        assert_eq!(c.aba_guardada(), "telegram");
        assert_eq!(AbaDeConexoes::de_chave(""), AbaDeConexoes::Telegram);
        // Sem nada lido, as abas aparecem desligadas.
        assert_eq!(
            c.ponto_da_aba(AbaDeConexoes::Pastas),
            PontoDeEstado::Desligado
        );
    }
}
