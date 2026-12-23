//! A ponte rodando: uma thread que publica as Telas, busca as ações do celular (long-poll),
//! publica o resumo das 8h e anda com recuo exponencial quando a rede cai.
//!
//! Só conexões de saída. O estado é observável ([`Ponte::estado`]) e o log sai por eventos curtos
//! de rótulo fixo ([`Ponte::colher_eventos`]): nunca valor, nome, token nem texto de resposta.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;

pub use crate::cliente::Credenciais;
use crate::cliente::{ClienteHub, ErroDoGateway};
use crate::decidir::{TELA_DECIDIR, tela_decidir, telas_das_decisoes};
use crate::despacho::{
    ACAO_ABRIR_TELA, ACAO_DECIDIR, ACAO_DESFAZER_DECISAO, ACAO_DESFAZER_PAUSA, ACAO_ESCOLHER,
    ACAO_ORDEM, ACAO_PAUSAR, ACAO_RETOMAR, Resposta, despachar, indisponivel,
};
use crate::envio::RecebedorDeEnvios;
use crate::formato::{dia_de, dia_mes, hora_de, hora_minuto};
use crate::manifesto::ID_DO_PLUGIN;
use crate::plano::{
    DecisoesDoHub, LimitesDosCiclos, LinhaDoHub, PainelDaRita, PlanoDoHub, RitaDoHub, VisaoDoCiclo,
};
use crate::recebimento::Recebimento;
use crate::resumo::{EstadoDoResumo, Passo, decidir};
use crate::telas::{
    ACAO_CARREGAR_CICLOS, Borda, CICLOS_POR_LADO, Carimbo, GRUPO_DOS_CICLOS, LugarNoCarrossel,
    MAXIMO_DE_DETALHES, TELA_PROPOSTAS, chave_de_conteudo, ciclo_a, ciclo_da_ordem, ciclo_da_tela,
    ciclo_da_tela_da_ocorrencia, ciclo_do_nome, id_da_tela_da_linha, id_da_tela_do_ciclo,
    ordem_do_ciclo, tela_do_ciclo_decidindo, tela_ocorrencia_com, tela_propostas,
};
use sbf_livro::{Ciclo, Data, DiaDeCorte};

/// O relógio da ponte (instante Unix em milissegundos). Injetado nos testes.
pub trait Relogio: Send + Sync {
    /// Agora, em ms.
    fn agora_ms(&self) -> i64;
}

/// O relógio do sistema.
#[derive(Debug, Clone, Copy, Default)]
pub struct RelogioDoSistema;

impl Relogio for RelogioDoSistema {
    fn agora_ms(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
    }
}

/// Como a ponte se comporta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// O endereço do Gateway (https).
    pub base: String,
    /// O id do plugin.
    pub plugin: String,
    /// Quanto o long-poll espera no Gateway (máximo 30 000).
    pub espera_ms: u64,
    /// De quanto em quanto tempo o card do ciclo corrente é republicado só para a hora de leitura
    /// andar, e a janela inteira de cards é relida.
    pub republicar_ms: i64,
    /// O primeiro recuo depois de uma falha de rede.
    pub recuo_inicial_ms: u64,
    /// O teto do recuo.
    pub recuo_maximo_ms: u64,
    /// Onde a ponte lembra quais ciclos já publicou (só números de ciclo, nenhum dado
    /// financeiro). Ao reiniciar, ela republica essa faixa inteira. `None`: não lembra.
    pub arquivo_dos_ciclos: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            base: "https://hub.chicofigueiredo.com.br".to_owned(),
            plugin: ID_DO_PLUGIN.to_owned(),
            espera_ms: 30_000,
            republicar_ms: 15 * 60_000,
            recuo_inicial_ms: 1_000,
            recuo_maximo_ms: 60_000,
            arquivo_dos_ciclos: None,
        }
    }
}

/// O estado da conexão, como a janela mostra em Conexões.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "situacao", rename_all = "snake_case")]
pub enum EstadoDaPonte {
    /// `hub.ativo` desligado (ou sem credencial): nenhuma conexão aberta.
    #[default]
    Desligada,
    /// Abrindo a conexão.
    Conectando,
    /// Funcionando.
    Conectada {
        /// Quando a última Tela foi publicada (ms Unix).
        ultima_tela_em: Option<i64>,
        /// Quantas ações do celular foram aplicadas desde que a ponte subiu.
        acoes_aplicadas: u64,
    },
    /// Fora do ar. `motivo` é uma frase fixa, sem conteúdo.
    Desconectada {
        /// Por quê.
        motivo: String,
    },
}

impl EstadoDaPonte {
    /// Uma frase curta para a janela e para `sbf hub estado`. `agora_ms` decide se a última
    /// Tela é "de hoje" (só a hora) ou de outro dia (dia e hora). Nunca leva conteúdo.
    #[must_use]
    pub fn frase(&self, agora_ms: i64) -> String {
        match self {
            Self::Desligada => "desligada".to_owned(),
            Self::Conectando => "conectando".to_owned(),
            Self::Conectada {
                ultima_tela_em,
                acoes_aplicadas,
            } => {
                let tela = match ultima_tela_em {
                    None => "nenhuma Tela publicada ainda".to_owned(),
                    Some(ms) if dia_de(*ms) == dia_de(agora_ms) => {
                        format!("última Tela às {}", hora_minuto(*ms))
                    }
                    Some(ms) => format!(
                        "última Tela em {} às {}",
                        dia_mes(dia_de(*ms)),
                        hora_minuto(*ms)
                    ),
                };
                format!("conectada · {tela} · {acoes_aplicadas} ações aplicadas")
            }
            Self::Desconectada { motivo } => format!("desconectada: {motivo}"),
        }
    }
}

const MOTIVO_SEM_REDE: &str = "sem conexão com o Gateway";
const MOTIVO_CREDENCIAL: &str = "credencial recusada";
const MOTIVO_AUTORIZACAO: &str = "o Gateway não autorizou o plugin";

/// Um envio do celular guardado no cofre, para o log: **só** o tamanho e o tipo (F3-CA-09).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnvioRegistrado {
    /// Bytes do arquivo.
    pub tamanho: usize,
    /// Um dos tipos aceitos (`image/jpeg`, `image/png`, `image/webp`, `application/pdf`).
    pub mime: &'static str,
}

/// O que o atendimento de uma ordem da Rita deu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Atendimento {
    /// Não há ordem nova na fila.
    SemOrdem,
    /// A Rita atendeu uma ordem (respondida).
    Atendida,
    /// Uma ordem foi dada como não atendida (sem provedor, sem rede...) e a fila anda.
    NaoAtendida,
    /// Não deu para ler ou gravar a fila agora: tenta de novo depois.
    Indisponivel,
}

/// Quem atende as ordens da Rita (spec 18, F2): **uma por vez**, na thread própria da ponte, com
/// quanto tempo o modelo precisar. Nunca roda na thread das ações: o toque no celular responde na
/// hora. A implementação vive fora deste crate (conhece o planejamento, a Rita e o Chaveiro).
pub trait ProcessadorDeOrdens: Send {
    /// Atende a próxima ordem nova, se houver, e devolve o que aconteceu.
    fn atender_proxima(&mut self) -> Atendimento;
}

/// Os avisos entre a thread das ações e a das ordens.
#[derive(Debug, Default)]
struct SinaisDasOrdens {
    /// Uma ordem entrou na fila agora (a thread das ações avisa).
    chegou: AtomicBool,
    /// A thread das ordens está atendendo ou acabou de ser avisada: a das ações espera pouco
    /// entre uma busca e outra, para republicar as Telas logo que a Rita terminar.
    ocupada: AtomicBool,
}

/// A espera do long-poll enquanto há ordem em andamento.
const ESPERA_COM_ORDEM_MS: u64 = 2_000;
/// De quanto em quanto tempo a thread das ordens olha a fila.
const OLHAR_A_FILA_MS: u64 = 300;
/// Quanto a thread das ordens espera depois de não conseguir ler a fila.
const ESPERA_SEM_FILA_MS: u64 = 5_000;

/// A ponte: o estado observável e a fila de eventos do log. Clonar dá outra mão no mesmo estado.
#[derive(Debug, Clone, Default)]
pub struct Ponte {
    estado: Arc<Mutex<EstadoDaPonte>>,
    eventos: Arc<Mutex<Vec<&'static str>>>,
    envios: Arc<Mutex<Vec<EnvioRegistrado>>>,
    ordens: Arc<SinaisDasOrdens>,
}

fn travar<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// O que fazer depois de uma falha.
enum Rumo {
    /// Segue o laço.
    Seguir,
    /// Espera o recuo e tenta de novo.
    Recuar,
    /// Para para sempre (credencial).
    Sair,
}

/// Dorme `ms` em fatias de 50 ms, parando se `acabou` virar `true`.
fn dormir_ate(ms: u64, acabou: &dyn Fn() -> bool) {
    let mut falta = ms;
    while falta > 0 && !acabou() {
        let fatia = falta.min(50);
        std::thread::sleep(Duration::from_millis(fatia));
        falta -= fatia;
    }
}

struct Laco<'a> {
    ponte: &'a Ponte,
    cfg: Config,
    cliente: ClienteHub,
    plano: Box<dyn PlanoDoHub>,
    /// A Rita do Hub, se esta ponte subiu com ela.
    rita: Option<Box<dyn RitaDoHub>>,
    relogio: &'a dyn Relogio,
    parar: &'a AtomicBool,
    versao: i64,
    /// Por Tela: a chave do conteúdo publicado e quando.
    publicadas: HashMap<String, (String, i64)>,
    icone_ok: bool,
    resumo: EstadoDoResumo,
    pendentes: Vec<(String, Resposta)>,
    acoes_aplicadas: u64,
    ultima_tela_em: Option<i64>,
    falhas: u32,
    /// Quanto esta volta do long-poll espera.
    espera_do_poll: u64,
    /// Os cards publicados: `order` → ciclo. O Gateway guarda até 60 páginas por grupo; a ponte
    /// espelha a poda por proximidade para saber o que ainda está lá.
    janela: BTreeMap<i64, Ciclo>,
    /// O ciclo de hoje na última passada (quando vira, o card `home` muda de lugar).
    corrente: Option<Ciclo>,
    /// As bordas do carrossel, lidas na última varredura completa.
    limites: Option<LimitesDosCiclos>,
    /// Quando a janela inteira foi relida pela última vez.
    ultima_completa_ms: Option<i64>,
    /// Ciclos a republicar na próxima passada (uma ação mexeu neles).
    sujos: BTreeSet<i64>,
    /// Ciclos com uma ordem da Rita em andamento: relidos enquanto ela trabalha.
    acompanhados: BTreeSet<i64>,
    /// Quantas perguntas dos vigias há (a linha do card do ciclo corrente).
    para_decidir: usize,
    /// As Telas de pergunta que estão no Gateway.
    perguntas_publicadas: BTreeSet<String>,
    /// A `order` da última página de grupo publicada (a âncora da poda do Gateway).
    ancora: i64,
    /// O cache de Telas de detalhe publicadas, a mais antiga primeiro.
    detalhes: Vec<String>,
    /// Do `screenId` de um detalhe à ocorrência e ao ciclo dela (o que já foi lido).
    indice: HashMap<String, (String, Ciclo)>,
    /// Do id da ocorrência ao ciclo dela.
    por_ocorrencia: HashMap<String, Ciclo>,
    /// Telas de versões antigas a apagar (`falta-pagar` e detalhes fora do cache).
    limpeza: Vec<String>,
    limpeza_montada: bool,
    /// Onde a faixa de ciclos publicados é lembrada entre execuções.
    arquivo_dos_ciclos: Option<PathBuf>,
    /// A faixa lida do arquivo ao subir, ainda por absorver.
    lembrados: Vec<i64>,
    /// A faixa já foi absorvida (só a partir daí o arquivo é regravado).
    faixa_absorvida: bool,
    /// Ciclos lembrados que ainda não entraram na janela: entram aos poucos, uma fatia por passada.
    faixa_pendente: BTreeSet<i64>,
    /// O que está gravado no arquivo agora.
    gravada: Vec<i64>,
}

/// Quantos ciclos lembrados voltam à janela (e ao Gateway) por passada.
const FAIXA_POR_PASSADA: usize = 12;
/// A versão do arquivo da faixa.
const VERSAO_DO_ARQUIVO_DE_CICLOS: u32 = 1;
/// O máximo de números que a leitura aceita do arquivo (o arquivo é só um palpite).
const MAXIMO_LIDO: usize = 1_000;

/// O arquivo da faixa: só números de ciclo (`order`).
#[derive(Debug, Serialize, Deserialize)]
struct FaixaGravada {
    versao: u32,
    ordens: Vec<i64>,
}

/// Lê a faixa lembrada. Ausente, ilegível, de outra versão ou corrompido: vazia (o comportamento
/// de quem nunca lembrou), sem pânico.
fn ler_faixa(caminho: &Path) -> Vec<i64> {
    let Ok(bytes) = std::fs::read(caminho) else {
        return Vec::new();
    };
    let Ok(f) = serde_json::from_slice::<FaixaGravada>(&bytes) else {
        return Vec::new();
    };
    if f.versao != VERSAO_DO_ARQUIVO_DE_CICLOS {
        return Vec::new();
    }
    let mut ordens: Vec<i64> = f
        .ordens
        .into_iter()
        .take(MAXIMO_LIDO)
        .filter(|o| ciclo_da_ordem(*o).is_some())
        .collect();
    ordens.sort_unstable();
    ordens.dedup();
    ordens
}

/// Grava a faixa por arquivo temporário e `rename` (nunca meio escrita).
fn gravar_faixa(caminho: &Path, ordens: &[i64]) -> std::io::Result<()> {
    use std::io::Write as _;
    let texto = serde_json::to_vec(&FaixaGravada {
        versao: VERSAO_DO_ARQUIVO_DE_CICLOS,
        ordens: ordens.to_vec(),
    })
    .map_err(std::io::Error::other)?;
    let mut tmp = caminho.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            o.mode(0o600);
        }
        let mut f = o.open(&tmp)?;
        f.write_all(&texto)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, caminho)
}

/// Quantos detalhes antigos a ponte apaga por passada.
const APAGAR_POR_PASSADA: usize = 40;
/// Quantas páginas por grupo o Gateway guarda.
const PAGINAS_POR_GRUPO: usize = 60;

impl Ponte {
    /// Uma ponte nova, `Desligada`.
    #[must_use]
    pub fn nova() -> Self {
        Self::default()
    }

    /// O estado agora.
    #[must_use]
    pub fn estado(&self) -> EstadoDaPonte {
        travar(&self.estado).clone()
    }

    /// Marca a ponte como desligada (o worker chama quando `hub.ativo` está desligado).
    pub fn desligar(&self) {
        *travar(&self.estado) = EstadoDaPonte::Desligada;
    }

    /// Marca a ponte como desconectada por um motivo de configuração (frase fixa).
    pub fn indisponivel(&self, motivo: &str) {
        *travar(&self.estado) = EstadoDaPonte::Desconectada {
            motivo: motivo.to_owned(),
        };
    }

    /// Os eventos de log desde a última chamada (rótulos fixos, sem conteúdo).
    #[must_use]
    pub fn colher_eventos(&self) -> Vec<&'static str> {
        std::mem::take(&mut *travar(&self.eventos))
    }

    /// Os envios do celular guardados desde a última chamada (o worker escreve "envio recebido"
    /// com o tamanho e o tipo; nunca o nome, o texto nem a nota).
    #[must_use]
    pub fn colher_envios(&self) -> Vec<EnvioRegistrado> {
        std::mem::take(&mut *travar(&self.envios))
    }

    pub(crate) fn envio_recebido(&self, tamanho: usize, mime: &'static str) {
        let mut e = travar(&self.envios);
        if e.len() < 200 {
            e.push(EnvioRegistrado { tamanho, mime });
        }
    }

    /// A thread das ordens: pega a fila, uma de cada vez, até a ponte parar.
    fn atender_ordens(
        &self,
        processador: &mut dyn ProcessadorDeOrdens,
        parar: &AtomicBool,
        encerrar: &AtomicBool,
    ) {
        let sinais = &self.ordens;
        let acabou = || parar.load(Ordering::Relaxed) || encerrar.load(Ordering::Relaxed);
        while !acabou() {
            if sinais.chegou.swap(false, Ordering::SeqCst) {
                sinais.ocupada.store(true, Ordering::SeqCst);
            }
            match processador.atender_proxima() {
                Atendimento::Atendida => {
                    sinais.ocupada.store(true, Ordering::SeqCst);
                    self.evento("ordem_atendida");
                }
                Atendimento::NaoAtendida => {
                    sinais.ocupada.store(true, Ordering::SeqCst);
                    self.evento("ordem_nao_atendida");
                }
                Atendimento::SemOrdem => {
                    // Só encerra o "ocupada" se ninguém avisou de ordem nova enquanto olhava.
                    if !sinais.chegou.load(Ordering::SeqCst) {
                        sinais.ocupada.store(false, Ordering::SeqCst);
                    }
                    dormir_ate(OLHAR_A_FILA_MS, &acabou);
                }
                Atendimento::Indisponivel => {
                    self.evento("fila_de_ordens_indisponivel");
                    sinais.ocupada.store(false, Ordering::SeqCst);
                    dormir_ate(ESPERA_SEM_FILA_MS, &acabou);
                }
            }
        }
    }

    pub(crate) fn evento(&self, rotulo: &'static str) {
        let mut e = travar(&self.eventos);
        if e.len() < 200 {
            e.push(rotulo);
        }
    }

    fn mudar(&self, novo: EstadoDaPonte) {
        *travar(&self.estado) = novo;
    }

    /// Roda a ponte até `parar` virar `true` ou a credencial ser recusada. Bloqueia: chame de uma
    /// thread própria (o laço do worker anda de 1 em 1 s e não pode esperar o long-poll).
    pub fn rodar(
        &self,
        config: Config,
        credenciais: Credenciais,
        plano: Box<dyn PlanoDoHub>,
        relogio: &dyn Relogio,
        parar: &AtomicBool,
    ) {
        self.rodar_com_envios(config, credenciais, plano, None, relogio, parar);
    }

    /// Como [`Ponte::rodar`], e com um `recebedor` também recebe os comprovantes que o celular
    /// compartilha (F3), numa segunda thread com cliente próprio: o long-poll das ações e o dos
    /// envios nunca esperam um pelo outro. Sem recebedor, nenhum envio é consumido.
    pub fn rodar_com_envios(
        &self,
        config: Config,
        credenciais: Credenciais,
        plano: Box<dyn PlanoDoHub>,
        recebedor: Option<Box<dyn RecebedorDeEnvios>>,
        relogio: &dyn Relogio,
        parar: &AtomicBool,
    ) {
        self.rodar_completa(
            config,
            credenciais,
            plano,
            None,
            recebedor,
            None,
            relogio,
            parar,
        );
    }

    /// Como [`Ponte::rodar_com_envios`], e com um `processador` a Rita atende as ordens do campo
    /// de busca e dos envios com nota, uma por vez, numa terceira thread; ao fim de cada ordem as
    /// Telas são republicadas. Sem processador, as ordens ficam na fila.
    #[allow(clippy::too_many_arguments)]
    pub fn rodar_completa(
        &self,
        config: Config,
        credenciais: Credenciais,
        plano: Box<dyn PlanoDoHub>,
        rita: Option<Box<dyn RitaDoHub>>,
        recebedor: Option<Box<dyn RecebedorDeEnvios>>,
        processador: Option<Box<dyn ProcessadorDeOrdens>>,
        relogio: &dyn Relogio,
        parar: &AtomicBool,
    ) {
        self.mudar(EstadoDaPonte::Conectando);
        self.evento("conectando");
        let folga = Duration::from_secs(15);
        let cliente =
            match ClienteHub::novo(&config.base, &config.plugin, credenciais.clone(), folga) {
                Ok(c) => c,
                Err(_) => {
                    self.mudar(EstadoDaPonte::Desconectada {
                        motivo: "endereço do Gateway inválido".to_owned(),
                    });
                    self.evento("endereco_invalido");
                    return;
                }
            };
        let envios = recebedor.and_then(|recebedor| {
            let cliente =
                ClienteHub::novo(&config.base, &config.plugin, credenciais, folga).ok()?;
            Some((cliente, recebedor))
        });
        let mut laco = Laco {
            ponte: self,
            cfg: config.clone(),
            cliente,
            plano,
            rita,
            relogio,
            parar,
            versao: 0,
            publicadas: HashMap::new(),
            icone_ok: false,
            resumo: EstadoDoResumo::default(),
            pendentes: Vec::new(),
            acoes_aplicadas: 0,
            ultima_tela_em: None,
            falhas: 0,
            espera_do_poll: config.espera_ms,
            janela: BTreeMap::new(),
            corrente: None,
            limites: None,
            ultima_completa_ms: None,
            sujos: BTreeSet::new(),
            acompanhados: BTreeSet::new(),
            para_decidir: 0,
            perguntas_publicadas: BTreeSet::new(),
            ancora: 0,
            detalhes: Vec::new(),
            indice: HashMap::new(),
            por_ocorrencia: HashMap::new(),
            limpeza: Vec::new(),
            limpeza_montada: false,
            lembrados: config
                .arquivo_dos_ciclos
                .as_deref()
                .map(ler_faixa)
                .unwrap_or_default(),
            arquivo_dos_ciclos: config.arquivo_dos_ciclos.clone(),
            faixa_absorvida: false,
            faixa_pendente: BTreeSet::new(),
            gravada: Vec::new(),
        };
        let encerrar = AtomicBool::new(false);
        std::thread::scope(|escopo| {
            if let Some((cliente, recebedor)) = envios {
                let mut recebimento = Recebimento {
                    ponte: self,
                    config: &config,
                    cliente,
                    recebedor,
                    relogio,
                    parar,
                    encerrar: &encerrar,
                    tentativas: HashMap::new(),
                };
                std::thread::Builder::new()
                    .name("sbf-hub-envios".to_owned())
                    .spawn_scoped(escopo, move || recebimento.rodar())
                    .ok();
            }
            if let Some(mut processador) = processador {
                let (ponte, encerrar) = (self, &encerrar);
                std::thread::Builder::new()
                    .name("sbf-hub-ordens".to_owned())
                    .spawn_scoped(escopo, move || {
                        ponte.atender_ordens(processador.as_mut(), parar, encerrar);
                    })
                    .ok();
            }
            laco.rodar();
            // O laço das ações acabou (parada ou credencial recusada): os envios também.
            encerrar.store(true, Ordering::Relaxed);
        });
    }
}

impl Laco<'_> {
    fn parado(&self) -> bool {
        self.parar.load(Ordering::Relaxed)
    }

    fn dormir(&self, ms: u64) {
        let mut falta = ms;
        while falta > 0 && !self.parado() {
            let fatia = falta.min(50);
            std::thread::sleep(Duration::from_millis(fatia));
            falta -= fatia;
        }
    }

    /// O long-poll espera pouco enquanto a Rita atende uma ordem, para as Telas saírem logo.
    fn espera_agora(&self) -> u64 {
        let sinais = &self.ponte.ordens;
        if sinais.ocupada.load(Ordering::SeqCst) || sinais.chegou.load(Ordering::SeqCst) {
            self.cfg.espera_ms.min(ESPERA_COM_ORDEM_MS)
        } else {
            self.cfg.espera_ms
        }
    }

    fn proxima_versao(&mut self) -> i64 {
        self.versao = (self.versao + 1).max(self.relogio.agora_ms());
        self.versao
    }

    fn conectada(&mut self) {
        if self.falhas > 0 {
            self.ponte.evento("reconectada");
        }
        self.falhas = 0;
        self.ponte.mudar(EstadoDaPonte::Conectada {
            ultima_tela_em: self.ultima_tela_em,
            acoes_aplicadas: self.acoes_aplicadas,
        });
    }

    fn rodar(&mut self) {
        while !self.parado() {
            // Decide a espera ANTES de olhar o plano: se a Rita acabou de terminar, o que a
            // manutenção lê já é o resultado dela.
            self.espera_do_poll = self.espera_agora();
            match self.manutencao() {
                Ok(()) => {}
                Err(e) => match self.tratar(&e, false) {
                    Rumo::Sair => return,
                    Rumo::Recuar => {
                        self.recuar();
                        continue;
                    }
                    Rumo::Seguir => {}
                },
            }
            if self.parado() {
                break;
            }
            match self.buscar_acao() {
                Ok(()) => self.conectada(),
                Err(e) => match self.tratar(&e, true) {
                    Rumo::Sair => return,
                    Rumo::Recuar | Rumo::Seguir => self.recuar(),
                },
            }
        }
    }

    fn tratar(&mut self, e: &ErroDoGateway, no_poll: bool) -> Rumo {
        match e {
            ErroDoGateway::CredencialRecusada => {
                self.ponte.mudar(EstadoDaPonte::Desconectada {
                    motivo: MOTIVO_CREDENCIAL.to_owned(),
                });
                self.ponte.evento("credencial_recusada");
                Rumo::Sair
            }
            ErroDoGateway::NaoAutorizado => {
                self.ponte.mudar(EstadoDaPonte::Desconectada {
                    motivo: MOTIVO_AUTORIZACAO.to_owned(),
                });
                self.ponte.evento("nao_autorizado");
                Rumo::Sair
            }
            e if e.transitorio() => {
                self.ponte.mudar(EstadoDaPonte::Desconectada {
                    motivo: MOTIVO_SEM_REDE.to_owned(),
                });
                self.ponte.evento("sem_conexao");
                Rumo::Recuar
            }
            _ => {
                self.ponte.evento("gateway_recusou");
                if no_poll { Rumo::Recuar } else { Rumo::Seguir }
            }
        }
    }

    fn recuar(&mut self) {
        self.falhas = self.falhas.saturating_add(1);
        let passo = self.falhas.saturating_sub(1).min(16);
        let ms = self
            .cfg
            .recuo_inicial_ms
            .saturating_mul(1u64 << passo)
            .min(self.cfg.recuo_maximo_ms);
        self.dormir(ms);
    }

    /// Ícone, Telas e resumo.
    fn manutencao(&mut self) -> Result<(), ErroDoGateway> {
        if !self.icone_ok {
            let v = self.proxima_versao();
            self.cliente.publicar_icone(v)?;
            self.icone_ok = true;
            self.ponte.evento("icone_publicado");
            self.conectada();
        }
        self.reenviar_resultados();
        let Some(corrente) = self.publicar_telas()? else {
            return Ok(());
        };
        self.passo_do_resumo(&corrente)?;
        self.apagar_antigas()
    }

    fn agora_e_hoje(&self) -> (i64, Data) {
        let agora = self.relogio.agora_ms();
        (agora, dia_de(agora))
    }

    /// Põe em `janela` os ciclos de `corrente - 6` a `corrente + 6` que estão dentro dos limites.
    fn abrir_janela_em_volta(&mut self, corrente: Ciclo, limites: &LimitesDosCiclos) {
        for i in -CICLOS_POR_LADO..=CICLOS_POR_LADO {
            let c = ciclo_a(corrente, i);
            if c >= limites.primeiro && c <= limites.ultimo {
                self.janela.insert(ordem_do_ciclo(&c), c);
            }
        }
        self.podar_janela();
    }

    /// Espelha a poda do Gateway (§3 do contrato): passando de 60 páginas, sai a mais distante da
    /// âncora, nunca a do ciclo corrente.
    fn podar_janela(&mut self) {
        let home = self.corrente.map(|c| ordem_do_ciclo(&c));
        while self.janela.len() > PAGINAS_POR_GRUPO {
            let ancora = self.ancora;
            let Some(longe) = self
                .janela
                .keys()
                .copied()
                .filter(|o| Some(*o) != home)
                .max_by_key(|o| (o - ancora).abs())
            else {
                break;
            };
            self.janela.remove(&longe);
            self.publicadas.remove(&id_da_tela_do_ciclo(
                &ciclo_da_ordem(longe).unwrap_or(Ciclo::do_mes(1970, 1, DiaDeCorte::PADRAO)),
            ));
        }
    }

    /// Na primeira janela depois de subir: os ciclos que o arquivo lembra (dentro dos limites e do
    /// teto de 60 páginas, os mais próximos do corrente primeiro) ficam pendentes. Não entram na
    /// janela já, para a primeira passada não despejar tudo no Gateway.
    fn absorver_faixa_lembrada(&mut self, corrente: Ciclo, limites: &LimitesDosCiclos) {
        if self.faixa_absorvida {
            return;
        }
        self.faixa_absorvida = true;
        let ordem_corrente = ordem_do_ciclo(&corrente);
        let mut extras: Vec<i64> = std::mem::take(&mut self.lembrados)
            .into_iter()
            .filter(|o| !self.janela.contains_key(o))
            .filter(|o| {
                ciclo_da_ordem(*o).is_some_and(|c| c >= limites.primeiro && c <= limites.ultimo)
            })
            .collect();
        extras.sort_by_key(|o| ((o - ordem_corrente).abs(), *o));
        extras.truncate(PAGINAS_POR_GRUPO.saturating_sub(self.janela.len()));
        self.faixa_pendente.extend(extras);
    }

    /// Passa uma fatia da faixa pendente para a janela, respeitando limites e o teto de 60.
    fn liberar_faixa(&mut self, corrente: Ciclo, limites: &LimitesDosCiclos) {
        let ordem_corrente = ordem_do_ciclo(&corrente);
        let mut fila: Vec<i64> = std::mem::take(&mut self.faixa_pendente)
            .into_iter()
            .collect();
        fila.sort_by_key(|o| ((o - ordem_corrente).abs(), *o));
        let mut fila = fila.into_iter();
        let mut liberados = 0;
        for o in fila.by_ref() {
            if liberados >= FAIXA_POR_PASSADA || self.janela.len() >= PAGINAS_POR_GRUPO {
                self.faixa_pendente.insert(o);
                break;
            }
            let Some(c) =
                ciclo_da_ordem(o).filter(|c| *c >= limites.primeiro && *c <= limites.ultimo)
            else {
                continue;
            };
            self.janela.insert(o, c);
            liberados += 1;
        }
        self.faixa_pendente.extend(fila);
        // Sem espaço na janela, o que sobrou não volta: o teto de 60 manda.
        if self.janela.len() >= PAGINAS_POR_GRUPO {
            self.faixa_pendente.clear();
        }
    }

    /// Grava a faixa (janela e pendentes) se mudou. Falha de disco só vira evento.
    fn lembrar_faixa(&mut self) {
        let Some(caminho) = self.arquivo_dos_ciclos.clone() else {
            return;
        };
        if !self.faixa_absorvida {
            return;
        }
        let mut atual: Vec<i64> = self
            .janela
            .keys()
            .chain(self.faixa_pendente.iter())
            .copied()
            .collect();
        atual.sort_unstable();
        atual.dedup();
        if atual == self.gravada {
            return;
        }
        match gravar_faixa(&caminho, &atual) {
            Ok(()) => self.gravada = atual,
            Err(_) => self.ponte.evento("ciclos_nao_lembrados"),
        }
    }

    /// Publica o que mudou desde a última vez e devolve a visão do ciclo corrente (para o resumo).
    ///
    /// Em cada passada: o card do ciclo corrente e os dois vizinhos, os ciclos que uma ação mexeu
    /// e os que a Rita está atendendo. A janela inteira só é relida na primeira passada, quando o
    /// ciclo vira e a cada `republicar_ms`. Os detalhes do ciclo corrente são pré-publicados; os
    /// dos outros só entram (e ficam num cache de 150) quando o celular os pede.
    fn publicar_telas(&mut self) -> Result<Option<VisaoDoCiclo>, ErroDoGateway> {
        let (agora, hoje) = self.agora_e_hoje();
        let corrente = Ciclo::da_data(hoje, DiaDeCorte::PADRAO);
        let virou = self.corrente != Some(corrente);
        let completa = virou
            || self.limites.is_none()
            || self
                .ultima_completa_ms
                .is_none_or(|t| agora - t >= self.cfg.republicar_ms);
        if completa {
            match self.plano.limites_dos_ciclos(hoje) {
                Ok(l) => self.limites = Some(l),
                Err(_) => {
                    self.ponte.evento("plano_indisponivel");
                    return Ok(None);
                }
            }
        }
        let Some(limites) = self.limites else {
            return Ok(None);
        };
        let painel = match self.rita.as_ref().map(|r| r.painel(hoje)) {
            None => PainelDaRita::default(),
            Some(Ok(p)) => p,
            Some(Err(_)) => {
                self.ponte.evento("plano_indisponivel");
                return Ok(None);
            }
        };
        let primeira_janela = !self.faixa_absorvida;
        if virou || self.janela.is_empty() {
            self.corrente = Some(corrente);
            self.abrir_janela_em_volta(corrente, &limites);
            self.absorver_faixa_lembrada(corrente, &limites);
        }
        // A faixa lembrada volta aos poucos: a primeira passada publica só o ±6 de sempre.
        if !primeira_janela {
            self.liberar_faixa(corrente, &limites);
        }

        let ordem_corrente = ordem_do_ciclo(&corrente);
        let rita_ativa = {
            let sinais = &self.ponte.ordens;
            sinais.ocupada.load(Ordering::SeqCst) || sinais.chegou.load(Ordering::SeqCst)
        };
        let mut alvo: BTreeSet<i64> = BTreeSet::new();
        if completa {
            alvo.extend(self.janela.keys().copied());
        } else {
            alvo.extend((-1..=1).map(|i| ordem_corrente + i));
            alvo.extend(self.sujos.iter().copied());
            alvo.extend(self.acompanhados.iter().copied());
            // Cards que entraram na janela e ainda não saíram (a faixa lembrada, ou uma
            // publicação que falhou no meio): uma fatia por passada.
            alvo.extend(
                self.janela
                    .iter()
                    .filter(|(_, c)| !self.publicadas.contains_key(&id_da_tela_do_ciclo(c)))
                    .map(|(o, _)| *o)
                    .take(FAIXA_POR_PASSADA),
            );
        }
        alvo.retain(|o| self.janela.contains_key(o));
        alvo.insert(ordem_corrente);
        self.sujos.clear();
        if !rita_ativa {
            self.acompanhados.clear();
        }

        // A Tela de propostas e depois os cards, o corrente por último (a âncora da poda do
        // Gateway é a última página publicada): quem toca num item nunca cai numa Tela que ainda
        // não existe.
        let propostas = tela_propostas(
            &painel,
            Carimbo {
                versao: 1,
                agora_ms: agora,
            },
        );
        self.publicar_simples(TELA_PROPOSTAS, propostas)?;
        // As perguntas antes dos cards: a linha "N para decidir" nunca aponta para o nada.
        match self.plano.decisoes(hoje) {
            Ok(d) => self.publicar_decisoes(&d, agora)?,
            Err(_) => self.ponte.evento("plano_indisponivel"),
        }
        let mut ordenados: Vec<i64> = alvo.into_iter().collect();
        ordenados.sort_by_key(|o| std::cmp::Reverse((o - ordem_corrente).abs()));
        let mut visao_corrente = None;
        for ordem in ordenados {
            let Some(ciclo) = self.janela.get(&ordem).copied() else {
                continue;
            };
            let visao = match self.plano.visao_do_ciclo(ciclo, hoje) {
                Ok(v) => v,
                Err(_) => {
                    self.ponte.evento("plano_indisponivel");
                    continue;
                }
            };
            self.publicar_ciclo(&visao, &painel, &limites, corrente, false)?;
            if ciclo == corrente {
                visao_corrente = Some(visao);
            }
        }
        self.podar_janela();
        self.lembrar_faixa();
        if completa {
            self.ultima_completa_ms = Some(agora);
            self.montar_limpeza();
        }
        Ok(visao_corrente)
    }

    /// Publica as Telas das perguntas (e a lista por último) e apaga as que sumiram. Sem nada
    /// para decidir nem para desfazer, não publica Tela nenhuma que já não estivesse lá.
    fn publicar_decisoes(&mut self, d: &DecisoesDoHub, agora: i64) -> Result<(), ErroDoGateway> {
        self.para_decidir = d.perguntas.len();
        let c = Carimbo {
            versao: 1,
            agora_ms: agora,
        };
        let mut telas = telas_das_decisoes(d, c);
        if telas.is_empty() && self.publicadas.contains_key(TELA_DECIDIR) {
            telas.push((TELA_DECIDIR.to_owned(), tela_decidir(d, c)));
        }
        let atuais: BTreeSet<String> = telas
            .iter()
            .map(|(id, _)| id.clone())
            .filter(|id| id != TELA_DECIDIR)
            .collect();
        for (id, tela) in telas {
            self.publicar_simples(&id, tela)?;
        }
        let sumidas: Vec<String> = self
            .perguntas_publicadas
            .difference(&atuais)
            .cloned()
            .collect();
        for id in sumidas {
            match self.cliente.apagar_tela(&id) {
                Ok(()) | Err(ErroDoGateway::NaoEncontrado) => {
                    self.perguntas_publicadas.remove(&id);
                    self.publicadas.remove(&id);
                    self.ponte.evento("tela_apagada");
                }
                Err(_) => self.ponte.evento("apagar_falhou"),
            }
        }
        self.perguntas_publicadas.extend(atuais);
        Ok(())
    }

    /// `abrir-tela` da lista ou de uma pergunta: publica de novo o que há para decidir.
    fn abrir_decisoes(&mut self, tela_id: &str) -> Resposta {
        let (agora, hoje) = self.agora_e_hoje();
        let Ok(d) = self.plano.decisoes(hoje) else {
            return indisponivel();
        };
        self.publicadas.remove(tela_id);
        let c = Carimbo {
            versao: 1,
            agora_ms: agora,
        };
        let publicou = self.publicar_decisoes(&d, agora).and_then(|()| {
            // A lista vazia só sai se alguém a pedir.
            if tela_id == TELA_DECIDIR {
                self.publicar_simples(TELA_DECIDIR, tela_decidir(&d, c))
            } else {
                Ok(())
            }
        });
        if publicou.is_err() {
            return Resposta {
                ok: false,
                mensagem: "Não consegui publicar agora; tente de novo".to_owned(),
            };
        }
        if tela_id != TELA_DECIDIR && !self.perguntas_publicadas.contains(tela_id) {
            return Resposta {
                ok: false,
                mensagem: "Isto já foi resolvido".to_owned(),
            };
        }
        Resposta {
            ok: true,
            mensagem: "Pronto".to_owned(),
        }
    }

    /// Publica o card de `visao`, os detalhes dela (todos se é o ciclo corrente; só os que já estão
    /// no cache nos outros) e apara o cache. `forcar` ignora a comparação com o que já foi
    /// publicado (o celular pediu a Tela: ela pode ter sido apagada do Gateway).
    fn publicar_ciclo(
        &mut self,
        visao: &VisaoDoCiclo,
        painel: &PainelDaRita,
        limites: &LimitesDosCiclos,
        corrente: Ciclo,
        forcar: bool,
    ) -> Result<(), ErroDoGateway> {
        let (agora, hoje) = self.agora_e_hoje();
        let ciclo = visao.ciclo;
        // O que o cache tem deste ciclo e a visão nova já não tem (a ocorrência saiu): lido ANTES
        // de reindexar.
        let vivas: HashSet<String> = visao.com_detalhe().map(id_da_tela_da_linha).collect();
        let sumidas: Vec<String> = self
            .detalhes
            .iter()
            .filter(|t| {
                !vivas.contains(*t) && self.indice.get(*t).is_some_and(|(_, c)| *c == ciclo)
            })
            .cloned()
            .collect();
        self.indexar(visao);
        let e_corrente = ciclo == corrente;

        // Detalhes: antes do card, para o toque num item nunca cair numa Tela que não existe.
        let mut protegidos: HashSet<String> = HashSet::new();
        for l in visao.com_detalhe().take(MAXIMO_DE_DETALHES) {
            let tela_id = id_da_tela_da_linha(l);
            if e_corrente {
                protegidos.insert(tela_id.clone());
            }
            if e_corrente || self.detalhes.contains(&tela_id) {
                self.publicar_detalhe(l, painel, forcar, e_corrente)?;
            }
        }
        // O que estava no cache e já não existe neste ciclo sai.
        // Apagar é só arrumação: um erro (inclusive 403/404) vai para o log e não impede de
        // publicar o card.
        for t in sumidas {
            if self.apagar_do_cache(&t).is_err() {
                self.ponte.evento("apagar_falhou");
            }
        }
        if e_corrente {
            let atuais: HashSet<String> = self.protegidos_do_corrente(&protegidos);
            if self.aparar_detalhes(&atuais).is_err() {
                self.ponte.evento("apagar_falhou");
            }
        }

        let lugar = LugarNoCarrossel {
            home: e_corrente,
            borda: if ciclo == limites.primeiro {
                Some(Borda::Primeira)
            } else if ciclo == limites.ultimo {
                Some(Borda::Ultima)
            } else {
                None
            },
        };
        let tela = tela_do_ciclo_decidindo(
            visao,
            painel,
            self.para_decidir,
            lugar,
            hoje,
            Carimbo {
                versao: 1,
                agora_ms: agora,
            },
        );
        let id = id_da_tela_do_ciclo(&ciclo);
        let chave = chave_de_conteudo(&tela);
        let republicar_relogio = e_corrente
            && self
                .publicadas
                .get(&id)
                .is_some_and(|a| agora - a.1 >= self.cfg.republicar_ms);
        let precisa =
            forcar || republicar_relogio || self.publicadas.get(&id).is_none_or(|a| a.0 != chave);
        if precisa {
            let mut tela = tela;
            tela["version"] = json!(self.proxima_versao());
            self.publicar_uma(&id, tela, &mut Some(chave))?;
            // A âncora da poda do Gateway é a última página que ele ACEITOU.
            self.ancora = ordem_do_ciclo(&ciclo);
        }
        Ok(())
    }

    /// Os detalhes que o aparar nunca apaga: os do ciclo corrente.
    fn protegidos_do_corrente(&self, atuais: &HashSet<String>) -> HashSet<String> {
        let mut p = atuais.clone();
        if let Some(c) = self.corrente {
            for (tela, (_, ciclo)) in &self.indice {
                if *ciclo == c {
                    p.insert(tela.clone());
                }
            }
        }
        p
    }

    /// Guarda de onde veio cada detalhe do ciclo (para o `abrir-tela` achar a ocorrência).
    fn indexar(&mut self, visao: &VisaoDoCiclo) {
        let ciclo = visao.ciclo;
        self.indice.retain(|_, (_, c)| *c != ciclo);
        self.por_ocorrencia.retain(|_, c| *c != ciclo);
        for l in visao.com_detalhe() {
            self.indice
                .insert(id_da_tela_da_linha(l), (l.id.clone(), ciclo));
            self.por_ocorrencia.insert(l.id.clone(), ciclo);
        }
    }

    /// Um detalhe: publica se mudou (ou `forcar`) e o põe no fim do cache (o mais recente).
    fn publicar_detalhe(
        &mut self,
        l: &LinhaDoHub,
        painel: &PainelDaRita,
        forcar: bool,
        tocar: bool,
    ) -> Result<(), ErroDoGateway> {
        let (agora, hoje) = self.agora_e_hoje();
        let id = id_da_tela_da_linha(l);
        let tela = tela_ocorrencia_com(
            l,
            painel,
            hoje,
            Carimbo {
                versao: 1,
                agora_ms: agora,
            },
        );
        let chave = chave_de_conteudo(&tela);
        if forcar || self.publicadas.get(&id).is_none_or(|a| a.0 != chave) {
            let mut tela = tela;
            tela["version"] = json!(self.proxima_versao());
            self.publicar_uma(&id, tela, &mut Some(chave))?;
        }
        match self.detalhes.iter().position(|t| *t == id) {
            Some(i) if tocar => {
                let t = self.detalhes.remove(i);
                self.detalhes.push(t);
            }
            Some(_) => {}
            None => self.detalhes.push(id),
        }
        Ok(())
    }

    /// Apaga do Gateway e do cache um detalhe.
    fn apagar_do_cache(&mut self, tela_id: &str) -> Result<(), ErroDoGateway> {
        match self.cliente.apagar_tela(tela_id) {
            Ok(()) | Err(ErroDoGateway::NaoEncontrado) => {}
            Err(e) => return Err(e),
        }
        self.detalhes.retain(|t| t != tela_id);
        self.publicadas.remove(tela_id);
        self.ponte.evento("tela_apagada");
        Ok(())
    }

    /// Mantém o cache em `MAXIMO_DE_DETALHES`: sai o de uso mais antigo que não é `protegido`.
    fn aparar_detalhes(&mut self, protegidos: &HashSet<String>) -> Result<(), ErroDoGateway> {
        while self.detalhes.len() > MAXIMO_DE_DETALHES {
            let Some(velho) = self
                .detalhes
                .iter()
                .find(|t| !protegidos.contains(*t))
                .cloned()
            else {
                break;
            };
            self.apagar_do_cache(&velho)?;
        }
        Ok(())
    }

    /// Na primeira varredura completa: o que as versões antigas publicaram (`falta-pagar` e os
    /// detalhes que o cache não tem) entra na fila para apagar.
    fn montar_limpeza(&mut self) {
        if self.limpeza_montada {
            return;
        }
        self.limpeza_montada = true;
        self.limpeza.push("falta-pagar".to_owned());
        let em_cache: HashSet<&String> = self.detalhes.iter().collect();
        let mut fora: Vec<String> = self
            .indice
            .keys()
            .filter(|t| !em_cache.contains(t))
            .cloned()
            .collect();
        fora.sort();
        self.limpeza.extend(fora);
    }

    /// Apaga um pedaço da fila de limpeza por passada (um 404 é só "já não existe").
    fn apagar_antigas(&mut self) -> Result<(), ErroDoGateway> {
        for _ in 0..APAGAR_POR_PASSADA {
            let Some(id) = self.limpeza.pop() else {
                break;
            };
            if self.detalhes.contains(&id) {
                continue;
            }
            match self.cliente.apagar_tela(&id) {
                Ok(()) => self.ponte.evento("tela_apagada"),
                Err(ErroDoGateway::NaoEncontrado) => {}
                Err(e) => {
                    self.limpeza.push(id);
                    return Err(e);
                }
            }
            self.publicadas.remove(&id);
        }
        Ok(())
    }

    /// Uma Tela sem grupo (as propostas): publica se mudou.
    fn publicar_simples(&mut self, id: &str, tela: serde_json::Value) -> Result<(), ErroDoGateway> {
        let chave = chave_de_conteudo(&tela);
        if self.publicadas.get(id).is_some_and(|a| a.0 == chave) {
            return Ok(());
        }
        let mut tela = tela;
        tela["version"] = json!(self.proxima_versao());
        self.publicar_uma(id, tela, &mut Some(chave))
    }

    /// Um `PUT`, com uma repetição se o Gateway disser que a versão é velha.
    fn publicar_uma(
        &mut self,
        id: &str,
        mut tela: serde_json::Value,
        chave: &mut Option<String>,
    ) -> Result<(), ErroDoGateway> {
        let resultado = match self.cliente.publicar_tela(&tela) {
            Err(ErroDoGateway::VersaoVelha(conhecida)) => {
                self.ponte.evento("versao_velha");
                self.versao = self.versao.max(conhecida.unwrap_or(0));
                tela["version"] = json!(self.proxima_versao());
                self.cliente.publicar_tela(&tela)
            }
            outro => outro,
        };
        resultado?;
        let agora = self.relogio.agora_ms();
        self.ultima_tela_em = Some(agora);
        if let Some(c) = chave.take() {
            self.publicadas.insert(id.to_owned(), (c, agora));
        }
        self.ponte.evento("tela_publicada");
        self.conectada();
        Ok(())
    }

    fn passo_do_resumo(&mut self, visao: &VisaoDoCiclo) -> Result<(), ErroDoGateway> {
        let agora = self.relogio.agora_ms();
        let hoje = dia_de(agora);
        match decidir(visao, hoje, hora_de(agora), &self.resumo) {
            Passo::Nada => {}
            Passo::Publicar(evento) => match self.cliente.publicar_alerta(&evento) {
                Ok(id) => {
                    self.resumo = EstadoDoResumo {
                        dia_publicado: Some(hoje),
                        alerta_id: Some(id),
                        resolvido: false,
                    };
                    self.ponte.evento("resumo_publicado");
                }
                Err(ErroDoGateway::JaResolvido) => {
                    self.resumo = EstadoDoResumo {
                        dia_publicado: Some(hoje),
                        alerta_id: None,
                        resolvido: true,
                    };
                }
                Err(e) => return Err(e),
            },
            Passo::Resolver(id) => match self.cliente.resolver_alerta(&id) {
                Ok(()) | Err(ErroDoGateway::NaoEncontrado) => {
                    self.resumo.resolvido = true;
                    self.ponte.evento("resumo_resolvido");
                }
                Err(e) => return Err(e),
            },
        }
        Ok(())
    }

    /// Long-poll de uma ação; aplica, republica as Telas e responde.
    fn buscar_acao(&mut self) -> Result<(), ErroDoGateway> {
        let Some(acao) = self.cliente.proxima_acao(self.espera_do_poll)? else {
            return Ok(());
        };
        // As ações do carrossel (carregar mais ciclos, abrir uma Tela sob demanda) são da ponte:
        // ela sabe o que está publicado. As outras vão ao plano.
        let da_ponte = matches!(acao.acao.as_str(), ACAO_CARREGAR_CICLOS | ACAO_ABRIR_TELA);
        let resposta = match acao.acao.as_str() {
            ACAO_CARREGAR_CICLOS => self.carregar_ciclos(&acao.params),
            ACAO_ABRIR_TELA => self.abrir_tela(&acao.params),
            _ => despachar(
                self.plano.as_mut(),
                self.rita.as_mut().map(|r| r.as_mut() as &mut dyn RitaDoHub),
                &acao,
                self.relogio.agora_ms(),
            ),
        };
        if resposta.ok && matches!(acao.acao.as_str(), ACAO_ORDEM | ACAO_ESCOLHER) {
            // A ordem já está na fila: a thread da Rita a pega e esta espera pouco por Telas.
            self.ponte.ordens.chegou.store(true, Ordering::SeqCst);
        }
        if resposta.ok {
            self.acoes_aplicadas += 1;
            self.ponte.evento("acao_aplicada");
        } else {
            self.ponte.evento("acao_recusada");
        }
        if !da_ponte {
            self.marcar_ciclos_da_acao(&acao);
            // As Telas primeiro: quando o celular lê o resultado, a Tela já é a nova.
            match self.publicar_telas() {
                Ok(Some(corrente)) => {
                    let _ = self.passo_do_resumo(&corrente);
                }
                Ok(None) => {}
                Err(e) if !e.transitorio() => self.ponte.evento("gateway_recusou"),
                Err(_) => {}
            }
        }
        self.responder(acao.id, resposta);
        Ok(())
    }

    /// Diz quais cards a ação mexeu: o da Tela de onde veio, o da ocorrência e, numa ordem, o do
    /// ciclo dela (a Rita o atende depois e a ponte o relê enquanto isso).
    fn marcar_ciclos_da_acao(&mut self, a: &crate::cliente::AcaoRecebida) {
        let mut ciclos: Vec<Ciclo> = Vec::new();
        if let Some(c) = ciclo_da_tela(&a.tela) {
            ciclos.push(c);
        }
        if let Some(c) = ciclo_da_tela_da_ocorrencia(&a.tela) {
            ciclos.push(c);
        } else if let Some((_, c)) = self.indice.get(&a.tela) {
            ciclos.push(*c);
        }
        if let Some(c) = a
            .params
            .get("ocorrencia")
            .and_then(serde_json::Value::as_str)
            .and_then(|o| self.por_ocorrencia.get(o))
        {
            ciclos.push(*c);
        }
        let da_ordem = a
            .params
            .get("ciclo")
            .and_then(serde_json::Value::as_str)
            .and_then(ciclo_do_nome);
        let e_ordem = matches!(a.acao.as_str(), ACAO_ORDEM | ACAO_ESCOLHER);
        if let Some(c) = da_ordem {
            ciclos.push(c);
        }
        // Pausar e retomar valem "daqui para frente": todos os cards publicados do ciclo da
        // ocorrência em diante mudam (as ocorrências de cada um entram ou saem das Pausadas).
        if matches!(
            a.acao.as_str(),
            ACAO_PAUSAR | ACAO_RETOMAR | ACAO_DESFAZER_PAUSA
        ) && let Some(desde) = ciclos.iter().map(ordem_do_ciclo).min()
        {
            ciclos.extend(self.janela.range(desde..).map(|(_, c)| *c));
        }
        // Uma resposta aos vigias pode mexer numa ocorrência de qualquer ciclo.
        if matches!(a.acao.as_str(), ACAO_DECIDIR | ACAO_DESFAZER_DECISAO) {
            ciclos.extend(self.janela.values().copied());
        }
        for c in ciclos {
            let o = ordem_do_ciclo(&c);
            // Um card fora da janela (depois de reiniciar a ponte, por exemplo) também é
            // republicado depois da ação, se está dentro dos limites.
            if self
                .limites
                .is_some_and(|l| c >= l.primeiro && c <= l.ultimo)
            {
                self.janela.entry(o).or_insert(c);
            }
            self.sujos.insert(o);
            if e_ordem {
                self.acompanhados.insert(o);
            }
        }
    }

    /// `carregar-ciclos` `{group, direction, order}`: publica os 6 ciclos seguintes naquela
    /// direção, respeitando as bordas.
    fn carregar_ciclos(&mut self, params: &serde_json::Map<String, serde_json::Value>) -> Resposta {
        let direcao = params.get("direction").and_then(serde_json::Value::as_str);
        let ordem = params.get("order").and_then(serde_json::Value::as_i64);
        let grupo_certo =
            params.get("group").and_then(serde_json::Value::as_str) == Some(GRUPO_DOS_CICLOS);
        let (Some(direcao @ ("before" | "after")), Some(ordem), true) =
            (direcao, ordem, grupo_certo)
        else {
            return Resposta {
                ok: false,
                mensagem: "Pedido inválido".to_owned(),
            };
        };
        let (agora, hoje) = self.agora_e_hoje();
        let corrente = Ciclo::da_data(hoje, DiaDeCorte::PADRAO);
        let limites = match self.plano.limites_dos_ciclos(hoje) {
            Ok(l) => l,
            Err(_) => return indisponivel(),
        };
        self.limites = Some(limites);
        let passo = if direcao == "before" { -1 } else { 1 };
        let (menor, maior) = (
            ordem_do_ciclo(&limites.primeiro),
            ordem_do_ciclo(&limites.ultimo),
        );
        let pedidos: Vec<Ciclo> = (1..=i64::from(CICLOS_POR_LADO))
            .filter_map(|i| ordem.checked_add(passo * i))
            .filter(|o| (menor..=maior).contains(o))
            .filter_map(ciclo_da_ordem)
            .collect();
        let painel = self.painel_atual(hoje);
        if pedidos.is_empty() {
            // Nada mais deste lado: republica a página da ponta (que leva `edge`) para o app dar a
            // borda por atendida, e responde ok.
            let ponta = if direcao == "before" {
                limites.primeiro
            } else {
                limites.ultimo
            };
            let Ok(visao) = self.plano.visao_do_ciclo(ponta, hoje) else {
                return indisponivel();
            };
            self.janela.insert(ordem_do_ciclo(&ponta), ponta);
            if self
                .publicar_ciclo(&visao, &painel, &limites, corrente, true)
                .is_err()
            {
                return Resposta {
                    ok: false,
                    mensagem: "Não consegui publicar agora; tente de novo".to_owned(),
                };
            }
            self.podar_janela();
            self.lembrar_faixa();
            return Resposta {
                ok: true,
                mensagem: "Não há mais ciclos deste lado".to_owned(),
            };
        }
        for c in &pedidos {
            self.janela.insert(ordem_do_ciclo(c), *c);
        }
        let mut n = 0usize;
        for c in &pedidos {
            let Ok(visao) = self.plano.visao_do_ciclo(*c, hoje) else {
                return indisponivel();
            };
            if self
                .publicar_ciclo(&visao, &painel, &limites, corrente, true)
                .is_err()
            {
                return Resposta {
                    ok: false,
                    mensagem: "Não consegui publicar agora; tente de novo".to_owned(),
                };
            }
            n += 1;
        }
        let _ = agora;
        self.podar_janela();
        self.lembrar_faixa();
        Resposta {
            ok: true,
            mensagem: format!("{n} ciclos carregados"),
        }
    }

    /// `abrir-tela` `{screenId}`: publica o card de um ciclo fora da janela ou o detalhe de uma
    /// ocorrência de qualquer ciclo.
    fn abrir_tela(&mut self, params: &serde_json::Map<String, serde_json::Value>) -> Resposta {
        let Some(tela_id) = params.get("screenId").and_then(serde_json::Value::as_str) else {
            return Resposta {
                ok: false,
                mensagem: "Pedido inválido".to_owned(),
            };
        };
        if tela_id == TELA_DECIDIR || tela_id.starts_with("perg-") {
            return self.abrir_decisoes(tela_id);
        }
        let (_, hoje) = self.agora_e_hoje();
        let corrente = Ciclo::da_data(hoje, DiaDeCorte::PADRAO);
        let limites = match self.plano.limites_dos_ciclos(hoje) {
            Ok(l) => l,
            Err(_) => return indisponivel(),
        };
        self.limites = Some(limites);
        let painel = self.painel_atual(hoje);
        let falhou = || Resposta {
            ok: false,
            mensagem: "Não consegui publicar agora; tente de novo".to_owned(),
        };
        if let Some(ciclo) = ciclo_da_tela(tela_id) {
            if ciclo < limites.primeiro || ciclo > limites.ultimo {
                return Resposta {
                    ok: false,
                    mensagem: "Este ciclo está fora do período".to_owned(),
                };
            }
            let Ok(visao) = self.plano.visao_do_ciclo(ciclo, hoje) else {
                return indisponivel();
            };
            self.janela.insert(ordem_do_ciclo(&ciclo), ciclo);
            if self
                .publicar_ciclo(&visao, &painel, &limites, corrente, true)
                .is_err()
            {
                return falhou();
            }
            self.podar_janela();
            self.lembrar_faixa();
            return Resposta {
                ok: true,
                mensagem: "Ciclo carregado".to_owned(),
            };
        }
        if tela_id == TELA_PROPOSTAS {
            return Resposta {
                ok: true,
                mensagem: "Pronto".to_owned(),
            };
        }
        // O ciclo vem no próprio id: a ocorrência é achada lendo aquele ciclo, sem depender do
        // que a ponte já publicou (o índice em memória some quando ela reinicia).
        let Some(ciclo) = ciclo_da_tela_da_ocorrencia(tela_id) else {
            return Resposta {
                ok: false,
                mensagem: "Não achei esta ocorrência; abra o ciclo de novo".to_owned(),
            };
        };
        if ciclo < limites.primeiro || ciclo > limites.ultimo {
            return Resposta {
                ok: false,
                mensagem: "Este ciclo está fora do período".to_owned(),
            };
        }
        let Ok(visao) = self.plano.visao_do_ciclo(ciclo, hoje) else {
            return indisponivel();
        };
        self.indexar(&visao);
        let Some(linha) = visao
            .com_detalhe()
            .find(|l| id_da_tela_da_linha(l) == tela_id)
        else {
            return Resposta {
                ok: false,
                mensagem: "Esta ocorrência saiu do ciclo".to_owned(),
            };
        };
        if self.publicar_detalhe(linha, &painel, true, true).is_err() {
            return falhou();
        }
        let protegidos = self.protegidos_do_corrente(&HashSet::new());
        if self.aparar_detalhes(&protegidos).is_err() {
            self.ponte.evento("apagar_falhou");
        }
        Resposta {
            ok: true,
            mensagem: "Ocorrência carregada".to_owned(),
        }
    }

    fn painel_atual(&self, hoje: Data) -> PainelDaRita {
        self.rita
            .as_ref()
            .and_then(|r| r.painel(hoje).ok())
            .unwrap_or_default()
    }

    fn responder(&mut self, id: String, r: Resposta) {
        match self.cliente.responder(&id, r.ok, &r.mensagem) {
            Ok(()) => {}
            Err(e) if e.transitorio() => {
                if self.pendentes.len() < 50 {
                    self.pendentes.push((id, r));
                }
                self.ponte.evento("resultado_adiado");
            }
            Err(_) => self.ponte.evento("resultado_recusado"),
        }
    }

    fn reenviar_resultados(&mut self) {
        let fila = std::mem::take(&mut self.pendentes);
        for (id, r) in fila {
            self.responder(id, r);
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn a_frase_do_estado_nao_leva_conteudo() {
        // 2026-12-01 12:30 em São Paulo.
        let agora = 1_796_139_000_000;
        assert_eq!(EstadoDaPonte::Desligada.frase(agora), "desligada");
        let c = EstadoDaPonte::Conectada {
            ultima_tela_em: Some(agora - 60_000),
            acoes_aplicadas: 3,
        };
        assert_eq!(
            c.frase(agora),
            "conectada · última Tela às 12:29 · 3 ações aplicadas"
        );
        let antiga = EstadoDaPonte::Conectada {
            ultima_tela_em: Some(agora - 86_400_000),
            acoes_aplicadas: 0,
        };
        assert_eq!(
            antiga.frase(agora),
            "conectada · última Tela em 30/11 às 12:30 · 0 ações aplicadas"
        );
        let d = EstadoDaPonte::Desconectada {
            motivo: "credencial recusada".to_owned(),
        };
        assert_eq!(d.frase(agora), "desconectada: credencial recusada");
    }

    #[test]
    fn o_estado_vai_e_volta_pelo_json_do_arquivo_do_worker() {
        let e = EstadoDaPonte::Conectada {
            ultima_tela_em: Some(5),
            acoes_aplicadas: 2,
        };
        let t = serde_json::to_string(&e).unwrap();
        assert_eq!(serde_json::from_str::<EstadoDaPonte>(&t).unwrap(), e);
        assert_eq!(
            serde_json::to_string(&EstadoDaPonte::Desligada).unwrap(),
            r#"{"situacao":"desligada"}"#
        );
    }
}
