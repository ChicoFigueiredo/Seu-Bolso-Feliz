//! A ponte rodando: uma thread que publica as Telas, busca as ações do celular (long-poll),
//! publica o resumo das 8h e anda com recuo exponencial quando a rede cai.
//!
//! Só conexões de saída. O estado é observável ([`Ponte::estado`]) e o log sai por eventos curtos
//! de rótulo fixo ([`Ponte::colher_eventos`]): nunca valor, nome, token nem texto de resposta.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;

pub use crate::cliente::Credenciais;
use crate::cliente::{ClienteHub, ErroDoGateway};
use crate::despacho::{ACAO_ESCOLHER, ACAO_ORDEM, Resposta, despachar};
use crate::envio::RecebedorDeEnvios;
use crate::formato::{dia_de, dia_mes, hora_de, hora_minuto};
use crate::manifesto::ID_DO_PLUGIN;
use crate::plano::{PainelDaRita, PlanoDoHub, RitaDoHub, VisaoDoCiclo};
use crate::recebimento::Recebimento;
use crate::resumo::{EstadoDoResumo, Passo, decidir};
use crate::telas::{Carimbo, TELA_INICIAL, chave_de_conteudo, tela_encerrada, telas_do_hub};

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
    /// De quanto em quanto tempo a Tela inicial é republicada só para a hora de leitura andar.
    pub republicar_ms: i64,
    /// O primeiro recuo depois de uma falha de rede.
    pub recuo_inicial_ms: u64,
    /// O teto do recuo.
    pub recuo_maximo_ms: u64,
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
}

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
        let agora = self.relogio.agora_ms();
        let hoje = dia_de(agora);
        let visao = match self.plano.visao(hoje) {
            Ok(v) => v,
            Err(_) => {
                self.ponte.evento("plano_indisponivel");
                return Ok(());
            }
        };
        self.publicar_telas(&visao)?;
        self.passo_do_resumo(&visao)
    }

    /// Publica o que mudou desde a última vez (e a inicial a cada `republicar_ms`, para a hora de
    /// leitura andar).
    fn publicar_telas(&mut self, visao: &VisaoDoCiclo) -> Result<(), ErroDoGateway> {
        let agora = self.relogio.agora_ms();
        let hoje = dia_de(agora);
        let painel = match self.rita.as_ref().map(|r| r.painel(hoje)) {
            None => PainelDaRita::default(),
            Some(Ok(p)) => p,
            Some(Err(_)) => {
                self.ponte.evento("plano_indisponivel");
                return Ok(());
            }
        };
        let telas = telas_do_hub(
            visao,
            &painel,
            hoje,
            Carimbo {
                versao: 1,
                agora_ms: agora,
            },
        );
        let vivas: HashSet<&str> = telas.iter().map(|(id, _)| id.as_str()).collect();

        // O que saiu do ciclo vira uma Tela sem ação (o Gateway não apaga).
        let saidas: Vec<String> = self
            .publicadas
            .keys()
            .filter(|id| !vivas.contains(id.as_str()) && !id.is_empty())
            .cloned()
            .collect();
        for id in saidas {
            let versao = self.proxima_versao();
            let tela = tela_encerrada(
                &id,
                Carimbo {
                    versao,
                    agora_ms: agora,
                },
            );
            self.publicar_uma(&id, tela, &mut None)?;
            self.publicadas.remove(&id);
        }

        for (id, tela) in telas {
            let chave = chave_de_conteudo(&tela);
            let vencida = |anterior: &(String, i64)| {
                id == TELA_INICIAL && agora - anterior.1 >= self.cfg.republicar_ms
            };
            let precisa = match self.publicadas.get(&id) {
                None => true,
                Some(a) => a.0 != chave || vencida(a),
            };
            if !precisa {
                continue;
            }
            let mut tela = tela;
            tela["version"] = json!(self.proxima_versao());
            self.publicar_uma(&id, tela, &mut Some(chave))?;
        }
        Ok(())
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
        let resposta = despachar(
            self.plano.as_mut(),
            self.rita.as_mut().map(|r| r.as_mut() as &mut dyn RitaDoHub),
            &acao,
            self.relogio.agora_ms(),
        );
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
        // As Telas primeiro: quando o celular lê o resultado, a Tela já é a nova.
        let hoje = dia_de(self.relogio.agora_ms());
        if let Ok(visao) = self.plano.visao(hoje) {
            if let Err(e) = self.publicar_telas(&visao)
                && !e.transitorio()
            {
                self.ponte.evento("gateway_recusou");
            }
            let _ = self.passo_do_resumo(&visao);
        }
        self.responder(acao.id, resposta);
        Ok(())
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
