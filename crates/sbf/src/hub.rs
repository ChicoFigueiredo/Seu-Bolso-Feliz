//! `sbf hub`: a ponte com o Chico Hub (spec 18, ADR-023).
//!
//! ```text
//! sbf hub credencial [--apagar]   guarda (ou apaga) o client_id e o segredo M2M no chaveiro
//! sbf hub credencial --stdin      o mesmo, lendo duas linhas da entrada (client_id, segredo)
//! sbf hub credencial --id         imprime só o client_id guardado (não é segredo)
//! sbf hub ativar [--desligar]     liga (ou desliga) hub.ativo em worker.json
//! sbf hub estado                  o que está ligado, a credencial e o estado da ponte
//! sbf hub manifesto               imprime o manifesto do plugin (para o registro no Hub)
//! sbf hub apagar-telas            lê screenIds da entrada (um por linha) e apaga cada Tela do plugin
//!                                 no Gateway; imprime só as contagens (nunca ids nem conteúdo)
//! sbf hub telas --inventario <cofre> [--hoje AAAA-MM-DD]
//!                                 ensaio sem rede: imprime em JSON as Telas que seriam publicadas
//!                                 (lê uma cópia do banco; nunca escreve nele)
//! ```
//!
//! A credencial vive no Chaveiro (`conexao:hub/client_id` e `conexao:hub/client_secret`), nunca em
//! `worker.json`. O segredo nunca vai a argv, log nem saída: `credencial` o lê sem eco. Quem liga
//! a ponte é `hub.ativo` em `worker.json`; o `sbf worker` a sobe numa thread própria.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use sbf_chaveiro::{Chaveiro, Segredo};
use sbf_hub::Credenciais;
use sbf_hub::cliente::{ClienteHub, ErroDoGateway};
use sbf_hub::manifesto::MANIFESTO;
use sbf_hub::plano::{
    AcaoDeDesfazer, AcaoDeDesfazerDaRita, AcaoDeDesfazerPausa, AcaoDeEscolher, AcaoDeExatas,
    AcaoDeInformar, AcaoDeInformarMarcados, AcaoDeOrdem, AcaoDePausar, AcaoDeProposta,
    AcaoDeRetomar, AplicadaDoHub, EntradasDoHub, ErroDoPlano, EstadoDaLinha, LimitesDosCiclos,
    LinhaDoHub, MotivoDaRecusa, NaturezaDaLinha, OpcaoDoHub, OrdemRecenteDoHub, PagamentoDoHub,
    PainelDaRita, PausaDaLinha, PerguntaDoHub, PlanoDoHub, PropostaDoHub, ProvaDoHub,
    RascunhoDoHub, ResultadoDaAcao, RitaDoHub, SituacaoDaOrdem, VisaoDoCiclo,
};
use sbf_hub::{
    AcaoDeDecidir, AcaoDeDesfazerDecisao, AchadoDoHub, BancoCego, DecisaoDoHub, DecisoesDoHub,
    LigavelDoHub, MotivoDaDecisao, PreTesteDoHub, RespondidaDoHub, RespostaDoHub,
};
use sbf_janela::mudancas::{Banco as BancoVigiado, Sonda};
use sbf_livro::{Ciclo, Data};
use sbf_planejamento::{
    Autor, Centavos, ErroDoPlanejamento, EstadoDaOcorrencia, IdOcorrencia,
    MotivoDaRecusa as MotivoDoPlano, Natureza, OcorrenciaDoHub, OrigemDaOrdem, OrigemDoPagamento,
    PausadaDoHub as PausadaDoPlano, Planejamento, PlanejamentoSqlite, ProvaDoHub as ProvaDoPlano,
    ResultadoDoHub, TipoDeDocumento,
};
use sbf_planejamento::{
    ColetaDaFonte, EscolhaNoHub, LuzDaProva, Motivo, PerguntaDoVigiaNoHub, Periodo,
};
use sbf_rita::ordens::NaturezaDaProposta;
use sbf_worker::config::Config;
use sbf_worker::estado::{EstadoDoWorker, agora};
use sbf_worker::laco::PreparoDoHub;

/// O rótulo (sob `conexao:`) do `client_id` da credencial M2M.
pub const ROTULO_DO_CLIENT_ID: &str = "hub/client_id";
/// O rótulo (sob `conexao:`) do segredo da credencial M2M.
pub const ROTULO_DO_SEGREDO: &str = "hub/client_secret";

const USO: &str = "uso: sbf hub credencial [--apagar|--stdin|--id] | ativar [--desligar] | estado | manifesto | apagar-telas | telas --inventario <cofre> [--hoje AAAA-MM-DD]";

fn ler(c: &Chaveiro, nome: &str) -> Option<String> {
    if !c.tem_segredo_de_conexao(nome) {
        return None;
    }
    let t = c.segredo_de_conexao(nome).ok()?.expor().trim().to_owned();
    (!t.is_empty()).then_some(t)
}

/// A credencial M2M guardada no Chaveiro, se está completa.
#[must_use]
pub fn credenciais_do_chaveiro(c: &Chaveiro) -> Option<Credenciais> {
    Some(Credenciais::novas(
        &ler(c, ROTULO_DO_CLIENT_ID)?,
        &ler(c, ROTULO_DO_SEGREDO)?,
    ))
}

/// O adaptador do [`PlanoDoHub`] sobre o planejamento do cofre (`<cofre>/planejamento.sqlite`).
///
/// **Abre o banco a cada operação** (como o MCP e a janela): nenhuma conexão fica de pé entre uma
/// leitura e outra, então o worker, a janela e o MCP dividem o mesmo arquivo sem segurar trava; o
/// `busy_timeout` do `Banco` cobre a espera quando outro processo está escrevendo, e as escritas do
/// Hub são transações `IMMEDIATE`. Se o arquivo não abre (ocupado demais, corrompido, de uma versão
/// mais nova do app) a operação vira [`ErroDoPlano::Indisponivel`] e a ponte tenta de novo depois.
///
/// Mapeamento (a ponte só conhece o que está em `sbf_hub::plano`):
///
/// - dinheiro: [`Centavos`] vira `i64`;
/// - estado: os seis estados do Hub têm par direto. A visão do plano já deixa de fora a dispensada
///   e as suprimidas por pausa ou cancelamento; se uma delas chegasse, a dispensada (nada mais a
///   pagar) vira `Conciliada` e as suprimidas viram `Prevista`;
/// - provas: só o documento do tipo comprovante entra (fatura, boleto, contrato, nota e outros não
///   provam pagamento); sem data no documento vale a do vínculo. Cada conciliação confirmada vira
///   a prova `pluggy` (movimento do Pluggy) ou `extrato` (linha de extrato), com data e valor, sem
///   o id do movimento;
/// - autor: sempre [`Autor::Hub`]; origem do pagamento: [`OrigemDoPagamento::Manual`].
pub struct PlanoDoHubSqlite {
    cofre: PathBuf,
    /// Onde está `planejamento.sqlite`: o próprio cofre, salvo no ensaio (que lê uma cópia).
    pasta_do_banco: PathBuf,
    hoje: Box<dyn Fn() -> Data + Send>,
    /// As últimas perguntas calculadas; valem enquanto os bancos, as coletas e o dia não mudam.
    guardadas: RefCell<Guardadas>,
}

impl PlanoDoHubSqlite {
    /// O plano do `cofre`; `hoje` dá o dia de São Paulo (injetado nos testes).
    pub fn novo(cofre: PathBuf, hoje: impl Fn() -> Data + Send + 'static) -> Self {
        Self {
            pasta_do_banco: cofre.clone(),
            cofre,
            hoje: Box::new(hoje),
            guardadas: RefCell::default(),
        }
    }

    /// Lê o `planejamento.sqlite` de outra pasta (a cópia do ensaio); saldos e movimentos seguem
    /// vindo do cofre.
    #[must_use]
    fn com_banco_em(mut self, pasta: PathBuf) -> Self {
        self.pasta_do_banco = pasta;
        self
    }

    fn abrir(&self) -> Result<PlanejamentoSqlite, ErroDoPlano> {
        let banco = sbf_planejamento::Banco::abrir(self.pasta_do_banco.join("planejamento.sqlite"))
            .map_err(erro_do_plano)?;
        let plano = PlanejamentoSqlite::novo(banco, crate::mcp::saldos_do_cofre(&self.cofre));
        let plano = crate::vigias::ligar_fontes(plano, &self.cofre);
        Ok(crate::script::com_calculo(plano))
    }

    fn calcular_decisoes(&self, hoje: Data) -> Result<DecisoesDoHub, ErroDoPlano> {
        let p = self.abrir()?;
        Ok(DecisoesDoHub {
            perguntas: p
                .perguntas_para_o_hub(hoje)
                .map_err(erro_do_plano)?
                .into_iter()
                .map(decisao_do_hub)
                .collect(),
            respondidas: p
                .respondidas_no_hub()
                .map_err(erro_do_plano)?
                .into_iter()
                .map(|r| RespondidaDoHub {
                    pergunta: r.pergunta,
                    alteracao: r.alteracao,
                    resumo: r.resumo,
                })
                .collect(),
        })
    }
}

/// As perguntas guardadas e o que diz se ainda valem.
#[derive(Default)]
struct Guardadas {
    /// `data_version` do planejamento e do inventário.
    sondas: Vec<Sonda>,
    chave: Option<(Data, Vec<ColetaDaFonte>)>,
    decisoes: DecisoesDoHub,
    #[cfg(test)]
    calculos: usize,
}

/// Marca nas linhas vencidas e em aberto do ciclo que o banco está cego para elas. Ciclo que não
/// começou não tem o que marcar.
fn marcar_banco_cego(
    p: &PlanejamentoSqlite,
    linhas: &mut [LinhaDoHub],
    ciclo: Ciclo,
    hoje: Data,
) -> Result<(), ErroDoPlano> {
    let vencida = |l: &LinhaDoHub| l.vencimento <= hoje && (l.falta > 0 || l.previsto.is_none());
    if !linhas.iter().any(vencida) {
        return Ok(());
    }
    let luzes = p
        .luzes(&Periodo::Ciclo(ciclo), hoje)
        .map_err(erro_do_plano)?;
    for l in linhas.iter_mut().filter(|l| vencida(l)) {
        l.banco_cego = luzes.iter().find_map(|(id, luz)| match luz.banco {
            LuzDaProva::Cega { dias } if id.to_string() == l.id => Some(BancoCego { dias }),
            _ => None,
        });
    }
    Ok(())
}

fn erro_do_plano(e: ErroDoPlanejamento) -> ErroDoPlano {
    match e {
        ErroDoPlanejamento::Banco(_) => ErroDoPlano::Indisponivel,
        _ => ErroDoPlano::Interno,
    }
}

fn estado_da_linha(e: EstadoDaOcorrencia) -> EstadoDaLinha {
    match e {
        EstadoDaOcorrencia::Prevista | EstadoDaOcorrencia::SuprimidaPorCancelamento => {
            EstadoDaLinha::Prevista
        }
        EstadoDaOcorrencia::SuprimidaPorPausa => EstadoDaLinha::Pausada,
        EstadoDaOcorrencia::PagoInformado => EstadoDaLinha::PagoInformado,
        EstadoDaOcorrencia::Parcial => EstadoDaLinha::Parcial,
        EstadoDaOcorrencia::Conciliada | EstadoDaOcorrencia::Dispensada => {
            EstadoDaLinha::Conciliada
        }
        EstadoDaOcorrencia::EmAtraso => EstadoDaLinha::EmAtraso,
        EstadoDaOcorrencia::Adiada => EstadoDaLinha::Adiada,
    }
}

/// O que a ocorrência é agora, em poucas palavras, para a proposta que precisa revisar (a Tela
/// o mostra no lugar de mandar o usuário de volta à Rita). Sem CPF, conta nem ID do Pix.
fn estado_atual_da_ocorrencia(atuais: &[OcorrenciaDoHub], id: Option<&str>) -> String {
    let Some(o) = id.and_then(|id| atuais.iter().find(|o| o.id == id)) else {
        return "a ocorrência saiu do ciclo".to_owned();
    };
    let situacao = if o.estado == EstadoDaOcorrencia::Conciliada {
        "conciliada".to_owned()
    } else if o.falta.0 > 0 {
        format!("falta {}", sbf_hub::formato::brl(o.falta.0))
    } else {
        "nada a pagar".to_owned()
    };
    match &o.centro {
        Some(c) => format!("{situacao}, centro {c}"),
        None => format!("{situacao}, sem centro"),
    }
}

/// Por quanto tempo uma pergunta da Rita aceita resposta em texto livre.
const MINUTOS_DA_PERGUNTA_ABERTA: i64 = 30;

/// Os ids das perguntas da Rita sem resposta, de ordens que entraram há menos de 30 minutos.
fn perguntas_abertas_recentes(p: &PlanejamentoSqlite) -> Result<Vec<String>, ErroDoPlano> {
    let mut abertas = Vec::new();
    for o in p.ordens_do_hub_recentes(40).map_err(erro_do_plano)? {
        if o.estado != "respondida"
            || !p
                .ordem_do_hub_e_recente(&o.id, MINUTOS_DA_PERGUNTA_ABERTA)
                .map_err(erro_do_plano)?
        {
            continue;
        }
        let guardada = o
            .resposta
            .as_deref()
            .map(crate::hub_ordens::ler_resposta)
            .unwrap_or_default();
        for q in guardada.perguntas {
            if !p.pergunta_ja_respondida(&q.id).map_err(erro_do_plano)? {
                abertas.push(q.id);
            }
        }
    }
    Ok(abertas)
}

fn linha_do_hub(o: OcorrenciaDoHub) -> LinhaDoHub {
    let provas = o
        .provas
        .into_iter()
        .filter_map(|p| match p {
            // Só o comprovante prova pagamento (fatura, boleto, contrato e nota não). A data é a
            // do documento, ou a do vínculo quando ele não tinha (o plano já a põe aqui).
            ProvaDoPlano::Documento {
                tipo: TipoDeDocumento::Comprovante,
                data: Some(data),
                ..
            } => Some(ProvaDoHub {
                tipo: "comprovante".to_owned(),
                data,
                valor: None,
            }),
            ProvaDoPlano::Documento { .. } => None,
            ProvaDoPlano::Conciliacao {
                data,
                valor,
                pluggy,
            } => Some(ProvaDoHub {
                tipo: if pluggy { "pluggy" } else { "extrato" }.to_owned(),
                data,
                valor: Some(valor.0),
            }),
        })
        .collect();
    LinhaDoHub {
        id: o.id,
        nome: o.nome,
        vencimento: o.vencimento,
        previsto: o.previsto.map(|c| c.0),
        informado: o.informado.0,
        conciliado: o.conciliado.0,
        falta: o.falta.0,
        a_conferir: o.a_conferir.0,
        estado: estado_da_linha(o.estado),
        centro: o.centro,
        grupo: o.grupo,
        subgrupo: o.subgrupo,
        natureza: natureza_da_linha(o.natureza),
        sem_valor_confirmado: o.sem_valor_confirmado,
        revisao: o.revisao,
        pagamentos: o
            .pagamentos
            .into_iter()
            .map(|p| PagamentoDoHub {
                id: p.id,
                valor: p.valor.0,
                data: p.data,
                origem: p.origem.texto().to_owned(),
                desfazivel: p.desfazivel,
            })
            .collect(),
        provas,
        pausa: None,
        banco_cego: None,
    }
}

/// `MM/AAAA`, como a Tela escreve o mês da pausa.
fn mes_e_ano(c: sbf_planejamento::Competencia) -> String {
    format!("{:02}/{:04}", c.mes, c.ano)
}

/// A pausada do ciclo como linha do Hub: o previsto fica, a pagar é zero e a linha leva a pausa.
fn pausada_do_hub(p: PausadaDoPlano) -> LinhaDoHub {
    // No mês em que a pausa começa o botão é "Desfazer a pausa"; depois dele, "Retomar".
    let comeca_neste_mes =
        IdOcorrencia::de_texto(&p.ocorrencia.id).is_some_and(|i| p.desde == i.competencia);
    LinhaDoHub {
        pausa: Some(PausaDaLinha {
            desde: mes_e_ano(p.desde),
            ate: p.ate.map(mes_e_ano),
            motivo: p.motivo,
            comeca_neste_mes,
        }),
        ..linha_do_hub(p.ocorrencia)
    }
}

fn natureza_da_linha(n: Natureza) -> NaturezaDaLinha {
    match n {
        Natureza::Saida => NaturezaDaLinha::Saida,
        Natureza::DescontoEmFolha => NaturezaDaLinha::DescontoEmFolha,
        Natureza::DentroDaFatura => NaturezaDaLinha::DentroDaFatura,
        // Uma entrada nunca vira linha do card (o resumo das entradas as soma à parte): se
        // chegasse, seria só informativa, como o dinheiro de passagem.
        Natureza::Passagem { .. } | Natureza::Entrada => NaturezaDaLinha::Passagem,
    }
}

fn motivo_da_recusa(m: MotivoDoPlano) -> MotivoDaRecusa {
    match m {
        MotivoDoPlano::OcorrenciaMudou => MotivoDaRecusa::OcorrenciaMudou,
        MotivoDoPlano::Conciliada => MotivoDaRecusa::Conciliada,
        MotivoDoPlano::ValorInvalido => MotivoDaRecusa::ValorInvalido,
        MotivoDoPlano::DataFutura => MotivoDaRecusa::DataFutura,
        MotivoDoPlano::PagamentoNaoEncontrado => MotivoDaRecusa::PagamentoNaoEncontrado,
        MotivoDoPlano::OcorrenciaNaoEncontrada => MotivoDaRecusa::OcorrenciaNaoEncontrada,
        MotivoDoPlano::PropostaDesatualizada => MotivoDaRecusa::PropostaDesatualizada,
        MotivoDoPlano::PropostaNaoEncontrada => MotivoDaRecusa::PropostaNaoEncontrada,
        MotivoDoPlano::PropostaJaDecidida => MotivoDaRecusa::PropostaJaDecidida,
        MotivoDoPlano::AlteracaoNaoEncontrada => MotivoDaRecusa::AlteracaoNaoEncontrada,
        MotivoDoPlano::NaoAplicavel => MotivoDaRecusa::NaoAplicavel,
        MotivoDoPlano::CompromissoMudou => MotivoDaRecusa::CompromissoMudou,
    }
}

fn resultado_da_acao(r: ResultadoDoHub) -> ResultadoDaAcao {
    match r {
        ResultadoDoHub::Aplicada { mensagem, .. } => ResultadoDaAcao::Aplicada { mensagem },
        ResultadoDoHub::JaAplicada { mensagem } => ResultadoDaAcao::JaAplicada { mensagem },
        ResultadoDoHub::RecusadaComMensagem { motivo, mensagem } => ResultadoDaAcao::Recusada {
            motivo: motivo_da_recusa(motivo),
            mensagem,
        },
        // A frase do motivo é da ponte (`despacho`): o plano não escreve texto de tela.
        ResultadoDoHub::Recusada { motivo } => ResultadoDaAcao::Recusada {
            motivo: motivo_da_recusa(motivo),
            mensagem: String::new(),
        },
    }
}

fn decisao_do_hub(q: PerguntaDoVigiaNoHub) -> DecisaoDoHub {
    DecisaoDoHub {
        id: q.id,
        motivo: match q.motivo {
            Motivo::Empate => MotivoDaDecisao::Empate,
            Motivo::ForaDaFaixa => MotivoDaDecisao::ForaDaFaixa,
            Motivo::Divergencia => MotivoDaDecisao::Divergencia,
            Motivo::SemDono => MotivoDaDecisao::SemDono,
            Motivo::Rascunho => MotivoDaDecisao::Rascunho,
        },
        ocorrencia: q.ocorrencia,
        compromisso: q.compromisso,
        vencimento: q.vencimento,
        previsto: q.previsto.map(|c| c.0),
        informado: q.informado.map(|c| c.0),
        achados: q
            .achados
            .into_iter()
            .map(|a| AchadoDoHub {
                chave: a.chave,
                documento: a.documento,
                quem: a.quem,
                data: a.data,
                valor: a.valor.map(|c| c.0),
            })
            .collect(),
        procura: q.procura,
        pre_teste: q.pre_teste.map(|t| PreTesteDoHub {
            meses: t.meses,
            achados: t.achados,
            empates: t.empates,
        }),
        grupos: q.grupos,
        ligaveis: q
            .ligaveis
            .into_iter()
            .map(|l| LigavelDoHub {
                ocorrencia: l.ocorrencia,
                nome: l.nome,
                vencimento: l.vencimento,
                previsto: l.previsto.map(|c| c.0),
            })
            .collect(),
        mais_ligaveis: q.mais_ligaveis,
    }
}

fn escolha_no_hub(r: RespostaDoHub) -> EscolhaNoHub {
    match r {
        RespostaDoHub::Escolher { achado } => EscolhaNoHub::Escolher { achado },
        RespostaDoHub::Nenhum => EscolhaNoHub::Nenhum,
        RespostaDoHub::SoNesteMes { achado } => EscolhaNoHub::SoNesteMes { achado },
        RespostaDoHub::AlargarFaixa { achado } => EscolhaNoHub::AlargarFaixa { achado },
        RespostaDoHub::NaoE => EscolhaNoHub::NaoE,
        RespostaDoHub::ValeOBanco => EscolhaNoHub::ValeOBanco,
        RespostaDoHub::ValeOInformado => EscolhaNoHub::ValeOInformado,
        RespostaDoHub::NovoUnico { nome, grupo } => EscolhaNoHub::NovoUnico { nome, grupo },
        RespostaDoHub::NovoRepetido { nome, grupo, anual } => {
            EscolhaNoHub::NovoRepetido { nome, grupo, anual }
        }
        RespostaDoHub::LigarA { ocorrencia } => EscolhaNoHub::LigarA { ocorrencia },
        RespostaDoHub::NaoEMeu => EscolhaNoHub::NaoEMeu,
        RespostaDoHub::Ativar => EscolhaNoHub::Ativar,
        RespostaDoHub::Descartar => EscolhaNoHub::Descartar,
    }
}

fn id_da_ocorrencia(texto: &str) -> Option<IdOcorrencia> {
    IdOcorrencia::de_texto(texto)
}

fn nao_encontrada() -> ResultadoDaAcao {
    ResultadoDaAcao::Recusada {
        motivo: MotivoDaRecusa::OcorrenciaNaoEncontrada,
        mensagem: String::new(),
    }
}

impl PlanoDoHub for PlanoDoHubSqlite {
    fn visao_do_ciclo(&self, ciclo: Ciclo, hoje: Data) -> Result<VisaoDoCiclo, ErroDoPlano> {
        let p = self.abrir()?;
        let v = p.visao_do_ciclo(ciclo, hoje).map_err(erro_do_plano)?;
        let mut linhas: Vec<LinhaDoHub> = v.saidas.into_iter().map(linha_do_hub).collect();
        marcar_banco_cego(&p, &mut linhas, ciclo, hoje)?;
        Ok(VisaoDoCiclo {
            ciclo: v.ciclo,
            linhas,
            outras: v.outras.into_iter().map(linha_do_hub).collect(),
            pausadas: v.pausadas.into_iter().map(pausada_do_hub).collect(),
            entradas: EntradasDoHub {
                salario_previsto: v.entradas.salario_previsto.0,
                salario_recebido: v.entradas.salario_recebido.0,
                outras_previsto: v.entradas.outras_previsto.0,
                outras_recebido: v.entradas.outras_recebido.0,
            },
        })
    }

    fn decisoes(&self, hoje: Data) -> Result<DecisoesDoHub, ErroDoPlano> {
        let mut g = self.guardadas.borrow_mut();
        if g.sondas.is_empty() {
            g.sondas = vec![
                Sonda::nova(
                    self.pasta_do_banco
                        .join(BancoVigiado::Planejamento.arquivo()),
                ),
                Sonda::nova(self.cofre.join(BancoVigiado::Inventario.arquivo())),
            ];
        }
        // Todas as sondas olham sempre (sem curto-circuito), e antes do cálculo: o que for
        // escrito durante ele aparece na passada seguinte.
        let mut mudou = false;
        for sonda in &mut g.sondas {
            mudou |= sonda.mudou();
        }
        let chave = Some((hoje, crate::vigias::coletas_do_cofre(&self.cofre)));
        if mudou || g.chave != chave {
            g.chave = None;
            g.decisoes = self.calcular_decisoes(hoje)?;
            g.chave = chave;
            #[cfg(test)]
            {
                g.calculos += 1;
            }
        }
        Ok(g.decisoes.clone())
    }

    fn decidir(&mut self, a: AcaoDeDecidir) -> Result<ResultadoDaAcao, ErroDoPlano> {
        self.abrir()?
            .responder_do_hub(&a.acao_id, &a.pergunta, &escolha_no_hub(a.resposta), a.hoje)
            .map(resultado_da_acao)
            .map_err(erro_do_plano)
    }

    fn desfazer_decisao(
        &mut self,
        a: AcaoDeDesfazerDecisao,
    ) -> Result<ResultadoDaAcao, ErroDoPlano> {
        self.abrir()?
            .desfazer_resposta_do_hub(&a.acao_id, &a.alteracao)
            .map(resultado_da_acao)
            .map_err(erro_do_plano)
    }

    fn limites_dos_ciclos(&self, hoje: Data) -> Result<LimitesDosCiclos, ErroDoPlano> {
        let l = self
            .abrir()?
            .limites_dos_ciclos(hoje)
            .map_err(erro_do_plano)?;
        Ok(LimitesDosCiclos {
            primeiro: l.primeiro,
            ultimo: l.ultimo,
        })
    }

    fn informar_marcados(
        &mut self,
        a: AcaoDeInformarMarcados,
    ) -> Result<ResultadoDaAcao, ErroDoPlano> {
        self.abrir()?
            .informar_marcados_do_hub(&a.acao_id, a.ciclo, &a.marcadas, Autor::Hub, a.hoje)
            .map(resultado_da_acao)
            .map_err(erro_do_plano)
    }

    fn informar_pagamento(&mut self, a: AcaoDeInformar) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let Some(id) = id_da_ocorrencia(&a.ocorrencia) else {
            return Ok(nao_encontrada());
        };
        let hoje = (self.hoje)();
        self.abrir()?
            .informar_pagamento_do_hub(
                &a.acao_id,
                &id,
                &a.revisao,
                Centavos(a.valor),
                a.data,
                Autor::Hub,
                None,
                None,
                OrigemDoPagamento::Manual,
                hoje,
            )
            .map(resultado_da_acao)
            .map_err(erro_do_plano)
    }

    fn pausar(&mut self, a: AcaoDePausar) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let Some(id) = id_da_ocorrencia(&a.ocorrencia) else {
            return Ok(nao_encontrada());
        };
        self.abrir()?
            .pausar_do_hub(&a.acao_id, &id, &a.revisao, &a.motivo, Autor::Hub, a.hoje)
            .map(resultado_da_acao)
            .map_err(erro_do_plano)
    }

    fn desfazer_pausa(&mut self, a: AcaoDeDesfazerPausa) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let Some(id) = id_da_ocorrencia(&a.ocorrencia) else {
            return Ok(nao_encontrada());
        };
        self.abrir()?
            .desfazer_pausa_do_hub(&a.acao_id, &id, &a.revisao, Autor::Hub, a.hoje)
            .map(resultado_da_acao)
            .map_err(erro_do_plano)
    }

    fn retomar(&mut self, a: AcaoDeRetomar) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let Some(id) = id_da_ocorrencia(&a.ocorrencia) else {
            return Ok(nao_encontrada());
        };
        self.abrir()?
            .retomar_do_hub(&a.acao_id, &id, &a.revisao, Autor::Hub, a.hoje)
            .map(resultado_da_acao)
            .map_err(erro_do_plano)
    }

    fn desfazer_pagamento(&mut self, a: AcaoDeDesfazer) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let Some(id) = id_da_ocorrencia(&a.ocorrencia) else {
            return Ok(nao_encontrada());
        };
        let hoje = (self.hoje)();
        // O pagamento vazio ("Não paguei" de uma conciliada) o próprio plano trata: conciliada abre
        // Para resolver; as outras dão `PagamentoNaoEncontrado`.
        self.abrir()?
            .desfazer_pagamento_do_hub(&a.acao_id, &id, &a.revisao, &a.pagamento, Autor::Hub, hoje)
            .map(resultado_da_acao)
            .map_err(erro_do_plano)
    }
}

impl RitaDoHub for PlanoDoHubSqlite {
    fn painel(&self, hoje: Data) -> Result<PainelDaRita, ErroDoPlano> {
        let p = self.abrir()?;
        let ordens = p.ordens_do_hub_recentes(40).map_err(erro_do_plano)?;
        let guardadas: Vec<(
            &sbf_planejamento::OrdemDoHub,
            crate::hub_ordens::RespostaGuardada,
        )> = ordens
            .iter()
            .map(|o| {
                (
                    o,
                    o.resposta
                        .as_deref()
                        .map(crate::hub_ordens::ler_resposta)
                        .unwrap_or_default(),
                )
            })
            .collect();

        let mut perguntas = Vec::new();
        for (o, r) in guardadas.iter().filter(|(o, _)| o.estado == "respondida") {
            for q in &r.perguntas {
                if p.pergunta_ja_respondida(&q.id).map_err(erro_do_plano)? {
                    continue;
                }
                perguntas.push(PerguntaDoHub {
                    id: q.id.clone(),
                    texto: q.texto.clone(),
                    ordem: o.texto.clone(),
                    opcoes: q
                        .opcoes
                        .iter()
                        .map(|(id, rotulo)| OpcaoDoHub {
                            id: id.clone(),
                            rotulo: rotulo.clone(),
                        })
                        .collect(),
                });
            }
        }

        // A visão do ciclo só é lida se alguma proposta precisa revisar (o estado atual dela).
        let mut visao_atual: Option<Vec<OcorrenciaDoHub>> = None;
        let mut propostas = Vec::new();
        for prop in p.propostas(true).map_err(erro_do_plano)? {
            if prop.origem != sbf_rita::ordens::sqlite::ORIGEM_DA_PROPOSTA {
                continue;
            }
            let achada = guardadas
                .iter()
                .flat_map(|(o, r)| r.propostas.iter().map(move |x| (*o, x)))
                .find(|(_, x)| x.id == prop.id);
            let exatas_da_ordem = achada
                .filter(|(_, x)| x.natureza == NaturezaDaProposta::Exata)
                .map(|(o, _)| o.id.clone());
            let precisa_revisar = p
                .proposta_precisa_revisar(&prop.id, hoje)
                .map_err(erro_do_plano)?;
            let estado_atual = if precisa_revisar {
                let atuais = match &visao_atual {
                    Some(v) => v,
                    None => {
                        let v = p.visao_para_o_hub(hoje).map_err(erro_do_plano)?;
                        visao_atual
                            .insert(v.no_ciclo.into_iter().chain(v.em_atraso_de_antes).collect())
                    }
                };
                let alvo = p.proposta_do_hub(&prop.id).map_err(erro_do_plano)?;
                Some(estado_atual_da_ocorrencia(
                    atuais,
                    alvo.as_ref().map(|r| r.ocorrencia.as_str()),
                ))
            } else {
                None
            };
            propostas.push(PropostaDoHub {
                id: prop.id.clone(),
                descricao: achada.map_or_else(
                    || "Alteração proposta pela Rita".to_owned(),
                    |(_, x)| x.descricao.clone(),
                ),
                sugeridos: achada.map(|(_, x)| x.sugeridos.clone()).unwrap_or_default(),
                precisa_revisar,
                ordem: achada.map(|(o, _)| o.texto.clone()),
                exatas_da_ordem,
                estado_atual,
            });
        }
        // A mais nova primeiro.
        propostas.reverse();

        // Os rascunhos de padrão das ordens recentes: só o aviso, sem botão (quem ativa é o
        // usuário, na janela).
        let rascunhos = guardadas
            .iter()
            .filter(|(o, _)| o.estado == "respondida")
            .flat_map(|(o, r)| {
                r.propostas
                    .iter()
                    .filter(|x| x.natureza == NaturezaDaProposta::RascunhoDePadrao)
                    .map(move |_| RascunhoDoHub {
                        ordem: o.texto.clone(),
                    })
            })
            .take(sbf_hub::telas::MAXIMO_DE_RASCUNHOS)
            .collect();

        let aplicadas = p
            .alteracoes_desfaziveis_de(&Autor::Rita, 10)
            .map_err(erro_do_plano)?
            .into_iter()
            .map(|e| AplicadaDoHub {
                alteracao: e.id,
                descricao: e.resumo,
            })
            .collect();

        let ordens_recentes = guardadas
            .iter()
            .take(5)
            .map(|(o, r)| OrdemRecenteDoHub {
                texto: o.texto.clone(),
                situacao: match o.estado.as_str() {
                    "respondida" => SituacaoDaOrdem::Respondida,
                    "falhou" => SituacaoDaOrdem::Falhou,
                    _ => SituacaoDaOrdem::Aguardando,
                },
                mensagem: r.mensagem.clone(),
            })
            .collect();
        Ok(PainelDaRita {
            perguntas,
            propostas,
            rascunhos,
            aplicadas,
            ordens: ordens_recentes,
        })
    }

    fn enfileirar_ordem(&mut self, a: AcaoDeOrdem) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let mut p = self.abrir()?;
        let id = format!("busca:{}", a.acao_id);
        // Texto livre em resposta (F2-CA-03): com UMA pergunta da Rita aberta há pouco, a ordem
        // a carrega (o motor lê o texto e as opções como contexto); com mais de uma, não liga.
        let abertas = perguntas_abertas_recentes(&p)?;
        let resposta_a = match abertas.as_slice() {
            [q] => Some(q.as_str()),
            _ => None,
        };
        let ciclo = a.ciclo.map(|c| c.nome());
        match resposta_a {
            Some(pergunta) => p.enfileirar_resposta_do_hub_no_ciclo(
                &id,
                &a.texto,
                a.dia_do_envio,
                a.ocorrencia.as_deref(),
                ciclo.as_deref(),
                (pergunta, ""),
            ),
            None => p.enfileirar_ordem_do_hub_no_ciclo(
                &id,
                OrigemDaOrdem::Busca,
                &a.texto,
                a.dia_do_envio,
                a.ocorrencia.as_deref(),
                ciclo.as_deref(),
                None,
            ),
        }
        .map_err(erro_do_plano)?;
        // Reenvio da mesma ação: a ordem já está (ou já foi atendida); a frase é a mesma.
        Ok(ResultadoDaAcao::Aplicada {
            mensagem: String::new(),
        })
    }

    fn escolher(&mut self, a: AcaoDeEscolher) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let mut p = self.abrir()?;
        let id = format!("escolha:{}", a.acao_id);
        // O mesmo toque de novo: a ordem já está na fila.
        if p.ordem_do_hub(&id).map_err(erro_do_plano)?.is_some() {
            return Ok(ResultadoDaAcao::Aplicada {
                mensagem: String::new(),
            });
        }
        if p.pergunta_ja_respondida(&a.pergunta)
            .map_err(erro_do_plano)?
        {
            return Ok(ResultadoDaAcao::Recusada {
                motivo: MotivoDaRecusa::PropostaJaDecidida,
                mensagem: "Você já respondeu esta pergunta".to_owned(),
            });
        }
        // A pergunta e a ordem de onde veio: o id da pergunta é `<ordem>-p<n>`.
        let ordens = p.ordens_do_hub_recentes(200).map_err(erro_do_plano)?;
        let achada = ordens.iter().find_map(|o| {
            let r = crate::hub_ordens::ler_resposta(o.resposta.as_deref()?);
            let q = r.perguntas.into_iter().find(|q| q.id == a.pergunta)?;
            let rotulo = q.opcoes.iter().find(|(i, _)| *i == a.opcao)?.1.clone();
            Some((o.clone(), rotulo))
        });
        let Some((origem, rotulo)) = achada else {
            return Ok(ResultadoDaAcao::Recusada {
                motivo: MotivoDaRecusa::PropostaNaoEncontrada,
                mensagem: "Esta pergunta não existe mais".to_owned(),
            });
        };
        let texto = format!(
            "Respondendo à sua pergunta sobre a ordem \u{201c}{}\u{201d}: escolho {rotulo}",
            origem.texto
        );
        let texto: String = texto.chars().take(1_900).collect();
        p.enfileirar_resposta_do_hub_no_ciclo(
            &id,
            &texto,
            a.dia_do_envio,
            origem.ocorrencia.as_deref(),
            origem.ciclo.as_deref(),
            (&a.pergunta, &a.opcao),
        )
        .map_err(erro_do_plano)?;
        Ok(ResultadoDaAcao::Aplicada {
            mensagem: String::new(),
        })
    }

    fn aprovar_proposta(&mut self, a: AcaoDeProposta) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let hoje = (self.hoje)();
        self.abrir()?
            .aprovar_proposta_do_hub(&a.acao_id, &a.proposta, hoje)
            .map(resultado_da_acao)
            .map_err(erro_do_plano)
    }

    fn aprovar_exatas(&mut self, a: AcaoDeExatas) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let hoje = (self.hoje)();
        let mut plano = self.abrir()?;
        // O conjunto é o das exatas que a Rita deixou nesta ordem: só o que a resposta
        // guardada marcou como `exata` entra (nunca um id vindo do celular).
        let propostas: Vec<String> = plano
            .ordem_do_hub(&a.ordem)
            .map_err(erro_do_plano)?
            .and_then(|o| o.resposta)
            .map(|r| crate::hub_ordens::ler_resposta(&r))
            .map(|r| {
                r.propostas
                    .into_iter()
                    .filter(|x| x.natureza == NaturezaDaProposta::Exata)
                    .map(|x| x.id)
                    .collect()
            })
            .unwrap_or_default();
        if propostas.is_empty() {
            return Ok(ResultadoDaAcao::Recusada {
                motivo: MotivoDaRecusa::PropostaNaoEncontrada,
                mensagem: String::new(),
            });
        }
        plano
            .aprovar_propostas_do_hub(&a.acao_id, &propostas, hoje)
            .map(resultado_da_acao)
            .map_err(erro_do_plano)
    }

    fn descartar_proposta(&mut self, a: AcaoDeProposta) -> Result<ResultadoDaAcao, ErroDoPlano> {
        self.abrir()?
            .descartar_proposta_do_hub(&a.acao_id, &a.proposta)
            .map(resultado_da_acao)
            .map_err(erro_do_plano)
    }

    fn desfazer_da_rita(
        &mut self,
        a: AcaoDeDesfazerDaRita,
    ) -> Result<ResultadoDaAcao, ErroDoPlano> {
        self.abrir()?
            .desfazer_alteracao_da_rita_do_hub(&a.acao_id, &a.alteracao)
            .map(resultado_da_acao)
            .map_err(erro_do_plano)
    }
}

/// **Ponto de injeção do plano.** Com o cofre na pasta dada (a que o worker recebeu em
/// `--inventario`), devolve o adaptador sobre o planejamento dele; sem a pasta, `None` e a ponte não
/// sobe (o worker registra "plano do hub indisponível" e o estado diz o mesmo).
#[must_use]
pub fn plano_do_hub(cofre: &Path) -> Option<Box<dyn PlanoDoHub>> {
    cofre.is_dir().then(|| {
        Box::new(PlanoDoHubSqlite::novo(
            cofre.to_path_buf(),
            Data::hoje_em_sao_paulo,
        )) as Box<dyn PlanoDoHub>
    })
}

/// **Ponto de injeção da Rita do Hub** (Tela de propostas e as ações dela): o mesmo adaptador
/// sobre o planejamento do cofre, entregue à parte do plano.
#[must_use]
pub fn rita_do_hub(cofre: &Path) -> Option<Box<dyn RitaDoHub>> {
    cofre.is_dir().then(|| {
        Box::new(PlanoDoHubSqlite::novo(
            cofre.to_path_buf(),
            Data::hoje_em_sao_paulo,
        )) as Box<dyn RitaDoHub>
    })
}

/// O ensaio sem rede: as Telas que a ponte publicaria hoje (a janela de 13 cards, os detalhes do
/// ciclo corrente e a Tela de propostas, o card corrente por último), como um vetor JSON. **Não escreve nada no cofre**: copia o banco para uma
/// pasta temporária (0700, some ao fim), confere a versão do esquema na cópia, recusa o que pediria
/// migração (a migração 10 grava) e lê a cópia. A cópia é de um instante: se o worker gravar bem
/// durante ela, o ensaio pode mostrar o estado de um instante antes. Nada de rede, chaveiro nem
/// `worker.json`.
fn telas_do_ensaio(cofre: &Path, hoje: Data, agora_ms: i64) -> Result<serde_json::Value, String> {
    let origem = cofre.join("planejamento.sqlite");
    if !origem.is_file() {
        return Err(format!(
            "não há planejamento.sqlite em {} (use --inventario <pasta-do-cofre>)",
            cofre.display()
        ));
    }
    let temporaria = tempfile::tempdir().map_err(|e| format!("pasta temporária: {e}"))?;
    // Só se lê o cofre: o banco (e o `-wal`, se o worker deixou um) vão para a pasta temporária e
    // tudo o que segue acontece na cópia. Abrir o original, mesmo só para leitura, deixaria `-shm`
    // e `-wal` na pasta do cofre.
    let copia = temporaria.path().join("planejamento.sqlite");
    std::fs::copy(&origem, &copia).map_err(|e| format!("não copiei o planejamento: {e}"))?;
    let wal = cofre.join("planejamento.sqlite-wal");
    if wal.is_file() {
        std::fs::copy(&wal, temporaria.path().join("planejamento.sqlite-wal"))
            .map_err(|e| format!("não copiei o planejamento: {e}"))?;
    }
    {
        let leitura = rusqlite::Connection::open_with_flags(
            &copia,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| format!("não abri a cópia do planejamento: {e}"))?;
        let versao: u32 = leitura
            .query_row("PRAGMA user_version", [], |l| l.get(0))
            .map_err(|e| e.to_string())?;
        if versao != sbf_planejamento::VERSAO_DO_ESQUEMA {
            return Err(format!(
                "o planejamento está na versão {versao} do esquema e o app espera a {}: rode antes numa cópia (abrir o banco migraria e gravaria nele).",
                sbf_planejamento::VERSAO_DO_ESQUEMA
            ));
        }
    }
    let plano = PlanoDoHubSqlite::novo(cofre.to_path_buf(), move || hoje)
        .com_banco_em(temporaria.path().to_path_buf());
    let painel = plano.painel(hoje).map_err(|e| e.to_string())?;
    let telas = sbf_hub::telas::telas_da_janela(
        &plano,
        &painel,
        hoje,
        sbf_hub::telas::Carimbo {
            versao: agora_ms,
            agora_ms,
        },
    )
    .map_err(|e| e.to_string())?;
    Ok(serde_json::Value::Array(
        telas.into_iter().map(|(_, t)| t).collect(),
    ))
}

/// `--inventario <cofre> [--hoje AAAA-MM-DD]`.
fn opcoes_do_ensaio(args: &[String]) -> Result<(PathBuf, Option<Data>), String> {
    let mut cofre = None;
    let mut hoje = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--inventario" => {
                cofre = Some(PathBuf::from(
                    it.next().ok_or("falta o valor de --inventario")?,
                ));
            }
            "--hoje" => {
                let t = it.next().ok_or("falta o valor de --hoje")?;
                hoje = Some(Data::de_iso(t).ok_or_else(|| format!("--hoje inválido: {t}"))?);
            }
            outro => return Err(format!("opção desconhecida: {outro}\n{USO}")),
        }
    }
    let cofre = cofre.ok_or_else(|| format!("falta --inventario <pasta-do-cofre>\n{USO}"))?;
    Ok((cofre, hoje))
}

fn cmd_telas(args: &[String]) -> Result<(), String> {
    let (cofre, hoje) = opcoes_do_ensaio(args)?;
    let hoje = hoje.unwrap_or_else(Data::hoje_em_sao_paulo);
    let agora_ms = i64::try_from(agora()).unwrap_or(0).saturating_mul(1000);
    let telas = telas_do_ensaio(&cofre, hoje, agora_ms)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&telas).map_err(|e| e.to_string())?
    );
    Ok(())
}

/// O que o worker precisa para subir a ponte. Só abre o chaveiro quando o worker pede (`hub.ativo`).
#[must_use]
pub fn preparo(cofre: &Path) -> PreparoDoHub {
    PreparoDoHub {
        credenciais: Chaveiro::abrir_na_pasta_padrao()
            .ok()
            .and_then(|c| credenciais_do_chaveiro(&c)),
        plano: plano_do_hub(cofre),
        rita: rita_do_hub(cofre),
        // As ordens à Rita (spec 18, F2): uma por vez, numa thread própria da ponte.
        ordens: cofre.is_dir().then(|| {
            Box::new(crate::hub_ordens::ProcessadorDoCofre::novo(
                cofre.to_path_buf(),
                crate::hub_ordens::cadeia_do_chaveiro(),
                Data::hoje_em_sao_paulo,
            )) as Box<dyn sbf_hub::ProcessadorDeOrdens>
        }),
        // O comprovante que o celular compartilha (spec 18, F3): grava no cofre e na Caixa de
        // entrada. Sem a pasta do cofre, a ponte nem sobe (o plano também falta).
        recebedor: cofre.is_dir().then(|| {
            Box::new(crate::hub_envio::RecebedorDoCofre::novo(
                cofre.to_path_buf(),
            )) as Box<dyn sbf_hub::RecebedorDeEnvios>
        }),
    }
}

fn pasta_de_dados() -> Result<PathBuf, String> {
    sbf_chaveiro::pasta_de_dados_do_app().map_err(|e| e.to_string())
}

/// Lê a credencial de `entrada`: duas linhas, `client_id` e depois o segredo. É o caminho do script
/// de registro, que entrega o segredo por um pipe: nada vai a argv.
fn credencial_do_stdin(entrada: &mut impl std::io::BufRead) -> Result<(String, String), String> {
    let mut ler = || -> Result<String, String> {
        let mut linha = String::new();
        entrada
            .read_line(&mut linha)
            .map_err(|e| format!("leitura da entrada: {e}"))?;
        Ok(linha.trim().to_owned())
    };
    let id = ler()?;
    let segredo = ler()?;
    if id.is_empty() || segredo.is_empty() {
        return Err("a entrada precisa de duas linhas: client_id e client_secret".to_owned());
    }
    Ok((id, segredo))
}

fn guardar_credencial(chaveiro: &Chaveiro, id: &str, segredo: &str) -> Result<(), String> {
    chaveiro
        .guardar_segredo_de_conexao(ROTULO_DO_CLIENT_ID, Segredo::novo(id))
        .map_err(|e| e.to_string())?;
    chaveiro
        .guardar_segredo_de_conexao(ROTULO_DO_SEGREDO, Segredo::novo(segredo))
        .map_err(|e| e.to_string())
}

fn cmd_credencial(args: &[String]) -> Result<(), String> {
    let chaveiro = Chaveiro::abrir_na_pasta_padrao().map_err(|e| format!("chaveiro: {e}"))?;
    if args.iter().any(|a| a == "--apagar") {
        for nome in [ROTULO_DO_CLIENT_ID, ROTULO_DO_SEGREDO] {
            chaveiro
                .apagar_segredo_de_conexao(nome)
                .map_err(|e| e.to_string())?;
        }
        println!("credencial do Chico Hub apagada do chaveiro.");
        return Ok(());
    }
    if args.iter().any(|a| a == "--id") {
        // O `client_id` não é segredo: o script de registro o compara com o do Gateway.
        let id = ler(&chaveiro, ROTULO_DO_CLIENT_ID).ok_or("sem credencial no chaveiro")?;
        println!("{id}");
        return Ok(());
    }
    if args.iter().any(|a| a == "--stdin") {
        let (id, segredo) = credencial_do_stdin(&mut std::io::stdin().lock())?;
        guardar_credencial(&chaveiro, &id, &segredo)?;
        println!("credencial do Chico Hub guardada no chaveiro.");
        return Ok(());
    }
    eprintln!(
        "Credencial M2M do plugin no Chico Hub (o segredo é mostrado uma vez, por scripts/hub/ligar-hub-sbf.sh)."
    );
    let id = crate::email::ler_linha("client_id: ")?;
    crate::email::eco(false);
    let segredo = crate::email::ler_linha("client_secret (não aparece): ");
    crate::email::eco(true);
    eprintln!();
    let segredo = segredo?;
    if id.is_empty() || segredo.is_empty() {
        return Err("client_id e client_secret são obrigatórios".to_owned());
    }
    guardar_credencial(&chaveiro, &id, &segredo)?;
    println!("credencial do Chico Hub guardada no chaveiro.");
    Ok(())
}

/// Liga (ou desliga) `hub.ativo` no `worker.json` de `arquivo`, sem tocar no resto do arquivo.
fn ativar_em(arquivo: &Path, ligar: bool) -> Result<(), String> {
    let mut config = Config::carregar(arquivo).map_err(|e| e.to_string())?;
    config.hub.ativo = ligar;
    config.salvar(arquivo).map_err(|e| e.to_string())
}

fn cmd_ativar(args: &[String]) -> Result<(), String> {
    let ligar = !args.iter().any(|a| a == "--desligar");
    ativar_em(&pasta_de_dados()?.join("worker.json"), ligar)?;
    println!(
        "hub.ativo = {ligar} em worker.json (reinicie o worker: systemctl --user restart sbf-worker.service)."
    );
    Ok(())
}

/// As linhas de `sbf hub estado`: nada de segredo, só o que está ligado e o que a ponte diz.
fn linhas_do_estado(
    config: &Config,
    tem_credencial: bool,
    worker: Option<&EstadoDoWorker>,
    agora_s: u64,
) -> Vec<String> {
    let rodando = worker.filter(|e| e.rodando(agora_s));
    let ponte = match (config.hub.ativo, rodando) {
        (false, _) => "desligada (hub.ativo = false em worker.json)".to_owned(),
        (true, None) => "worker parado".to_owned(),
        (true, Some(e)) => e.hub.as_ref().map_or_else(
            || "sem estado ainda".to_owned(),
            |h| h.frase(i64::try_from(agora_s).unwrap_or(0) * 1000),
        ),
    };
    vec![
        format!("ativo: {}", if config.hub.ativo { "sim" } else { "não" }),
        format!("gateway: {}", config.hub.base),
        format!("plugin: {}", config.hub.plugin),
        format!(
            "credencial no chaveiro: {}",
            if tem_credencial {
                "sim"
            } else {
                "não (rode `sbf hub credencial`)"
            }
        ),
        format!("ponte: {ponte}"),
    ]
}

fn cmd_estado() -> Result<(), String> {
    let pasta = pasta_de_dados()?;
    let config = Config::carregar(&pasta.join("worker.json")).map_err(|e| e.to_string())?;
    let tem = Chaveiro::abrir_na_pasta_padrao()
        .ok()
        .is_some_and(|c| credenciais_do_chaveiro(&c).is_some());
    let worker = EstadoDoWorker::ler(&pasta.join("worker-estado.json"));
    for l in linhas_do_estado(&config, tem, worker.as_ref(), agora()) {
        println!("{l}");
    }
    Ok(())
}

/// O que o `sbf hub apagar-telas` fez: só números, nunca ids nem conteúdo.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContagemDeApagar {
    /// O Gateway apagou (204).
    pub apagadas: usize,
    /// O Gateway respondeu 404.
    pub ja_nao_existiam: usize,
    /// Linhas fora de `^[a-z][a-z0-9-]{0,63}$`: puladas sem ir à rede.
    pub invalidas: usize,
    /// `ciclo-*` (a ponte gerencia sozinha) e as que o Gateway recusou (401/403/outro 4xx).
    pub recusadas: usize,
    /// Falhas de rede, 429 e 5xx.
    pub erros: usize,
}

impl ContagemDeApagar {
    fn linhas(&self) -> [String; 5] {
        [
            format!("apagadas: {}", self.apagadas),
            format!("já não existiam: {}", self.ja_nao_existiam),
            format!("inválidas: {}", self.invalidas),
            format!("recusadas: {}", self.recusadas),
            format!("erros: {}", self.erros),
        ]
    }
}

/// O `screenId` cabe no padrão do SDK (`^[a-z][a-z0-9-]{0,63}$`), o que também exclui `/`, `?` e `#`.
fn id_de_tela_valido(id: &str) -> bool {
    let b = id.as_bytes();
    (1..=64).contains(&b.len())
        && b[0].is_ascii_lowercase()
        && b[1..]
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

/// Apaga no Gateway cada `screenId` de `entrada` (um por linha; linhas vazias não contam). Os de
/// card de ciclo (`ciclo-`) ficam com a ponte.
fn apagar_telas_com(
    cliente: &mut ClienteHub,
    entrada: impl std::io::BufRead,
) -> Result<ContagemDeApagar, String> {
    let mut n = ContagemDeApagar::default();
    for linha in entrada.lines() {
        let linha = linha.map_err(|e| format!("leitura da entrada: {e}"))?;
        let id = linha.trim();
        if id.is_empty() {
            continue;
        }
        if !id_de_tela_valido(id) {
            n.invalidas += 1;
        } else if id.starts_with("ciclo-") {
            n.recusadas += 1;
        } else {
            match cliente.apagar_tela(id) {
                Ok(()) => n.apagadas += 1,
                Err(ErroDoGateway::NaoEncontrado) => n.ja_nao_existiam += 1,
                Err(
                    ErroDoGateway::NaoAutorizado
                    | ErroDoGateway::CredencialRecusada
                    | ErroDoGateway::Recusado(_),
                ) => n.recusadas += 1,
                Err(_) => n.erros += 1,
            }
        }
    }
    Ok(n)
}

fn cmd_apagar_telas() -> Result<(), String> {
    let pasta = pasta_de_dados()?;
    let config = Config::carregar(&pasta.join("worker.json")).map_err(|e| e.to_string())?;
    let chaveiro = Chaveiro::abrir_na_pasta_padrao().map_err(|e| format!("chaveiro: {e}"))?;
    let credenciais = credenciais_do_chaveiro(&chaveiro)
        .ok_or("sem credencial no chaveiro (rode `sbf hub credencial`)")?;
    let mut cliente = ClienteHub::novo(
        &config.hub.base,
        &config.hub.plugin,
        credenciais,
        std::time::Duration::from_secs(15),
    )
    .map_err(|_| "endereço do Gateway inválido".to_owned())?;
    let contagem = apagar_telas_com(&mut cliente, std::io::stdin().lock())?;
    for l in contagem.linhas() {
        println!("{l}");
    }
    Ok(())
}

/// `sbf hub ...`.
pub fn rodar(args: &[String]) -> ExitCode {
    let r = match args.first().map(String::as_str) {
        Some("credencial") => cmd_credencial(&args[1..]),
        Some("estado") => cmd_estado(),
        Some("telas") => cmd_telas(&args[1..]),
        Some("ativar") => cmd_ativar(&args[1..]),
        Some("apagar-telas") => cmd_apagar_telas(),
        Some("manifesto") => {
            print!("{MANIFESTO}");
            Ok(())
        }
        _ => Err(USO.to_owned()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("sbf hub: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use sbf_hub::EstadoDaPonte;

    fn cliente_do_falso(g: &crate::hub_envio::comum_do_hub::GatewayFalso) -> ClienteHub {
        use crate::hub_envio::comum_do_hub::{CLIENT_ID, SEGREDO};
        ClienteHub::novo(
            &g.url,
            "br.chico.seu-bolso-feliz",
            Credenciais::novas(CLIENT_ID, SEGREDO),
            std::time::Duration::from_secs(5),
        )
        .unwrap()
    }

    #[test]
    fn apagar_telas_conta_apagadas_inexistentes_invalidas_e_recusadas_sem_imprimir_ids() {
        let g = crate::hub_envio::comum_do_hub::GatewayFalso::iniciar();
        for id in [
            "ocorrencia-a",
            "ocorrencia-b",
            "ciclo-2026-11",
            "oc-202611-aa",
        ] {
            g.estado().telas.insert(
                id.to_owned(),
                serde_json::json!({"screenId": id, "version": 1}),
            );
        }
        let entrada = "ocorrencia-a\n\n   \nocorrencia-b\nocorrencia-zz\nciclo-2026-11\nMaiuscula\na/b\n9abc\n";
        let mut cliente = cliente_do_falso(&g);
        let n = apagar_telas_com(&mut cliente, entrada.as_bytes()).unwrap();
        assert_eq!(
            n,
            ContagemDeApagar {
                apagadas: 2,
                ja_nao_existiam: 1,
                invalidas: 3,
                recusadas: 1,
                erros: 0
            }
        );
        // O card de ciclo e o que não estava na entrada seguem lá.
        assert!(g.tela("ciclo-2026-11").is_some());
        assert!(g.tela("oc-202611-aa").is_some());
        assert!(g.tela("ocorrencia-a").is_none() && g.tela("ocorrencia-b").is_none());
        // Só contagens: nenhum id na saída.
        let saida = n.linhas().join("\n");
        assert!(
            !saida.contains("ocorrencia") && !saida.contains("ciclo-"),
            "{saida}"
        );
        assert!(saida.contains("apagadas: 2"));
    }

    #[test]
    fn apagar_telas_com_o_gateway_recusando_conta_recusadas_e_sem_gateway_conta_erros() {
        let g = crate::hub_envio::comum_do_hub::GatewayFalso::iniciar();
        g.estado().telas.insert(
            "ocorrencia-a".to_owned(),
            serde_json::json!({"screenId": "ocorrencia-a"}),
        );
        g.estado().delete_recusado = true;
        let mut cliente = cliente_do_falso(&g);
        let n = apagar_telas_com(&mut cliente, "ocorrencia-a\nocorrencia-b\n".as_bytes()).unwrap();
        assert_eq!((n.apagadas, n.recusadas, n.erros), (0, 2, 0));
        assert!(g.tela("ocorrencia-a").is_some());
        // Gateway que não responde: erro de rede, não "recusada".
        let base_morta = {
            let porta = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            format!("http://{}", porta.local_addr().unwrap())
        };
        let mut sem_rede = ClienteHub::novo(
            &base_morta,
            "br.chico.seu-bolso-feliz",
            Credenciais::novas("x", "y"),
            std::time::Duration::from_secs(1),
        )
        .unwrap();
        let n = apagar_telas_com(&mut sem_rede, "ocorrencia-a\n".as_bytes()).unwrap();
        assert_eq!((n.apagadas, n.erros), (0, 1));
    }

    #[test]
    fn o_padrao_do_id_de_tela_e_o_do_sdk() {
        for ok in ["a", "ocorrencia-x1", &"a".repeat(64)] {
            assert!(id_de_tela_valido(ok), "{ok}");
        }
        for ruim in [
            "",
            "A",
            "1a",
            "-a",
            "a b",
            "a/b",
            "a?b",
            "a#b",
            "a_b",
            &"a".repeat(65),
        ] {
            assert!(!id_de_tela_valido(ruim), "{ruim}");
        }
    }

    #[test]
    fn o_manifesto_impresso_e_o_do_plugin() {
        let m: serde_json::Value = serde_json::from_str(MANIFESTO).unwrap();
        assert_eq!(m["id"], "br.chico.seu-bolso-feliz");
        assert_eq!(m["homeGroup"], "ciclos");
        assert_eq!(m["onDemand"]["actionId"], "abrir-tela");
    }

    #[test]
    fn sem_o_cofre_nao_ha_plano_e_com_ele_o_plano_abre() {
        let d = tempfile::tempdir().unwrap();
        assert!(plano_do_hub(&d.path().join("nao-existe")).is_none());
        assert!(plano_do_hub(d.path()).is_some());
    }

    // ---------------------------------------------------------------- o adaptador

    use sbf_hub::plano::{
        AcaoDeDesfazer, AcaoDeInformar, EstadoDaLinha, MotivoDaRecusa, ResultadoDaAcao,
    };
    use sbf_livro::Data;
    use sbf_planejamento::{
        Alteracao, Autor, Banco, Centavos, Certeza, Competencia, Conciliacao, Fonte, Frequencia,
        IdOcorrencia, Natureza, NovoRecorrente, Planejamento, PlanejamentoSqlite, Prazo, SemSaldos,
        TipoDeDocumento, Versao,
    };

    const HOJE: Data = Data {
        ano: 2026,
        mes: 11,
        dia: 25,
    };

    fn d(a: i32, m: u8, dia: u8) -> Data {
        Data::nova(a, m, dia).unwrap()
    }

    /// Um cofre fictício com o compromisso "Diarista" (R$ 600,00, dia 28).
    fn cofre_com_diarista() -> (tempfile::TempDir, String) {
        let pasta = tempfile::tempdir().unwrap();
        let mut s = PlanejamentoSqlite::novo(
            Banco::abrir(pasta.path().join("planejamento.sqlite")).unwrap(),
            Box::new(SemSaldos),
        );
        let alvo = s
            .aplicar(
                Alteracao::CriarRecorrente {
                    recorrente: NovoRecorrente {
                        nome: "Diarista".into(),
                        grupo: "Casa".into(),
                        subgrupo: None,
                        posicao: 1,
                        natureza: Natureza::Saida,
                        prazo: Prazo::SemFim,
                        primeira_versao: Versao {
                            id: String::new(),
                            desde: Competencia { ano: 2026, mes: 10 },
                            valor: Some(Centavos(60_000)),
                            certeza: Certeza::Confirmado,
                            fonte: Fonte::Usuario,
                            frequencia: Frequencia::Mensal { dia: 28 },
                            conta: None,
                            centro: Some("Casa".into()),
                            fornecedor: None,
                            categoria: None,
                            nota: None,
                        },
                    },
                    origem: None,
                },
                Autor::Usuario,
            )
            .unwrap()
            .alvo;
        (pasta, alvo)
    }

    fn plano(cofre: &std::path::Path) -> PlanoDoHubSqlite {
        PlanoDoHubSqlite::novo(cofre.to_path_buf(), || HOJE)
    }

    fn ciclo_de_hoje() -> sbf_livro::Ciclo {
        sbf_livro::Ciclo::da_data(HOJE, sbf_livro::DiaDeCorte::PADRAO)
    }

    fn a_ocorrencia(p: &PlanoDoHubSqlite) -> sbf_hub::LinhaDoHub {
        p.visao_do_ciclo(ciclo_de_hoje(), HOJE)
            .unwrap()
            .linhas
            .remove(0)
    }

    fn informar(
        p: &mut PlanoDoHubSqlite,
        acao: &str,
        l: &sbf_hub::LinhaDoHub,
        valor: i64,
    ) -> ResultadoDaAcao {
        p.informar_pagamento(AcaoDeInformar {
            acao_id: acao.to_owned(),
            ocorrencia: l.id.clone(),
            revisao: l.revisao.clone(),
            valor,
            data: d(2026, 11, 24),
            autor: sbf_hub::AUTOR_HUB,
        })
        .unwrap()
    }

    #[test]
    fn a_visao_traz_a_ocorrencia_do_ciclo_com_os_valores_do_plano() {
        let (cofre, _) = cofre_com_diarista();
        let v = plano(cofre.path())
            .visao_do_ciclo(ciclo_de_hoje(), HOJE)
            .unwrap();
        assert_eq!(v.inicio(), d(2026, 11, 20));
        assert_eq!(v.fim(), d(2026, 12, 19));
        // Só a ocorrência deste ciclo: a de outubro, em atraso, é do ciclo dela (2026-10) e não
        // volta aqui.
        assert_eq!(v.linhas.len(), 1);
        let antes = plano(cofre.path())
            .visao_do_ciclo(ciclo_de_hoje().anterior(), HOJE)
            .unwrap();
        assert_eq!(antes.linhas.len(), 1);
        assert_eq!(antes.linhas[0].vencimento, d(2026, 10, 28));
        assert_eq!(antes.linhas[0].estado, EstadoDaLinha::EmAtraso);
        let l = &v.linhas[0];
        assert_eq!(l.grupo, "Casa");
        assert_eq!(l.subgrupo, None);
        assert_eq!(l.natureza, sbf_hub::NaturezaDaLinha::Saida);
        assert_eq!(l.nome, "Diarista");
        assert_eq!(l.vencimento, d(2026, 11, 28));
        assert_eq!(l.previsto, Some(60_000));
        assert_eq!((l.informado, l.conciliado, l.falta), (0, 0, 60_000));
        assert_eq!(l.estado, EstadoDaLinha::Prevista);
        assert_eq!(l.centro.as_deref(), Some("Casa"));
        assert!(!l.revisao.is_empty());
    }

    #[test]
    fn a_pausada_vira_linha_com_a_pausa_fora_das_saidas_e_a_pagar_zero() {
        let (cofre, rec) = cofre_com_diarista();
        let mut s = PlanejamentoSqlite::novo(
            Banco::abrir(cofre.path().join("planejamento.sqlite")).unwrap(),
            Box::new(SemSaldos),
        );
        let base = s.recorrente(&rec).unwrap().unwrap().versao_do_registro;
        s.aplicar(
            Alteracao::Pausar {
                recorrente: rec,
                desde: Competencia { ano: 2026, mes: 11 },
                ate: Some(Competencia { ano: 2027, mes: 2 }),
                motivo: "agora quem paga é ela".into(),
                versao_base: base,
            },
            Autor::Usuario,
        )
        .unwrap();
        drop(s);
        let v = plano(cofre.path())
            .visao_do_ciclo(ciclo_de_hoje(), HOJE)
            .unwrap();
        assert!(v.linhas.is_empty(), "fora das saídas: {:?}", v.linhas);
        assert_eq!(v.pausadas.len(), 1);
        let l = &v.pausadas[0];
        assert_eq!(l.nome, "Diarista");
        assert_eq!(l.estado, EstadoDaLinha::Pausada);
        assert_eq!((l.previsto, l.falta), (Some(60_000), 0));
        let pausa = l.pausa.as_ref().expect("a pausa");
        assert_eq!(pausa.desde, "11/2026");
        assert_eq!(pausa.ate.as_deref(), Some("02/2027"));
        assert_eq!(pausa.motivo, "agora quem paga é ela");
        // Uma ocorrência comum não leva pausa.
        assert!(
            plano(cofre.path())
                .visao_do_ciclo(
                    sbf_livro::Ciclo::da_data(d(2027, 2, 25), sbf_livro::DiaDeCorte::PADRAO),
                    HOJE
                )
                .unwrap()
                .linhas
                .iter()
                .all(|l| l.pausa.is_none())
        );
    }

    #[test]
    fn paguei_soma_aparece_na_visao_e_o_mesmo_id_nao_repete() {
        let (cofre, _) = cofre_com_diarista();
        let mut p = plano(cofre.path());
        let l = a_ocorrencia(&p);
        let r = informar(&mut p, "acao-1", &l, 20_000);
        assert!(matches!(r, ResultadoDaAcao::Aplicada { .. }), "{r:?}");
        let depois = a_ocorrencia(&p);
        assert_eq!((depois.informado, depois.falta), (20_000, 40_000));
        assert_eq!(depois.estado, EstadoDaLinha::Parcial);
        assert_eq!(depois.pagamentos.len(), 1);
        let pg = &depois.pagamentos[0];
        assert_eq!(
            (pg.valor, pg.data, pg.origem.as_str()),
            (20_000, d(2026, 11, 24), "manual")
        );
        // O mesmo id de novo (revisão velha, até): um efeito só.
        let r = informar(&mut p, "acao-1", &l, 20_000);
        assert!(matches!(r, ResultadoDaAcao::JaAplicada { .. }), "{r:?}");
        assert_eq!(a_ocorrencia(&p).pagamentos.len(), 1);
    }

    #[test]
    fn revisao_velha_data_futura_e_valor_invalido_sao_recusados_com_o_motivo() {
        let (cofre, _) = cofre_com_diarista();
        let mut p = plano(cofre.path());
        let l = a_ocorrencia(&p);
        informar(&mut p, "acao-1", &l, 10_000);
        // `l` guarda a revisão de antes do pagamento.
        let r = informar(&mut p, "acao-2", &l, 5_000);
        assert!(matches!(
            r,
            ResultadoDaAcao::Recusada {
                motivo: MotivoDaRecusa::OcorrenciaMudou,
                ..
            }
        ));
        let nova = a_ocorrencia(&p);
        let futuro = p
            .informar_pagamento(AcaoDeInformar {
                acao_id: "acao-3".to_owned(),
                ocorrencia: nova.id.clone(),
                revisao: nova.revisao.clone(),
                valor: 100,
                data: d(2026, 11, 26),
                autor: sbf_hub::AUTOR_HUB,
            })
            .unwrap();
        assert!(matches!(
            futuro,
            ResultadoDaAcao::Recusada {
                motivo: MotivoDaRecusa::DataFutura,
                ..
            }
        ));
        let zero = informar(&mut p, "acao-4", &nova, 0);
        assert!(matches!(
            zero,
            ResultadoDaAcao::Recusada {
                motivo: MotivoDaRecusa::ValorInvalido,
                ..
            }
        ));
    }

    #[test]
    fn nao_paguei_desfaz_so_aquele_pagamento() {
        let (cofre, _) = cofre_com_diarista();
        let mut p = plano(cofre.path());
        let l = a_ocorrencia(&p);
        informar(&mut p, "acao-1", &l, 20_000);
        let l = a_ocorrencia(&p);
        informar(&mut p, "acao-2", &l, 10_000);
        let l = a_ocorrencia(&p);
        assert_eq!(l.pagamentos.len(), 2);
        let primeiro = l.pagamentos[0].id.clone();
        let r = p
            .desfazer_pagamento(AcaoDeDesfazer {
                acao_id: "acao-3".to_owned(),
                ocorrencia: l.id.clone(),
                revisao: l.revisao.clone(),
                pagamento: primeiro,
            })
            .unwrap();
        assert!(matches!(r, ResultadoDaAcao::Aplicada { .. }), "{r:?}");
        let depois = a_ocorrencia(&p);
        assert_eq!(depois.pagamentos.len(), 1);
        assert_eq!(depois.informado, 10_000);
        // Sem pagamento e sem conciliação: nada a desfazer.
        let r = p
            .desfazer_pagamento(AcaoDeDesfazer {
                acao_id: "acao-4".to_owned(),
                ocorrencia: depois.id.clone(),
                revisao: depois.revisao.clone(),
                pagamento: "pg-que-nao-existe".to_owned(),
            })
            .unwrap();
        assert!(matches!(
            r,
            ResultadoDaAcao::Recusada {
                motivo: MotivoDaRecusa::PagamentoNaoEncontrado,
                ..
            }
        ));
    }

    #[test]
    fn nao_paguei_de_conciliada_chega_vazio_e_abre_para_resolver() {
        let (cofre, alvo) = cofre_com_diarista();
        // O banco diz que pagou: uma conciliação confirmada, sem pagamento informado.
        let mut s = PlanejamentoSqlite::novo(
            Banco::abrir(cofre.path().join("planejamento.sqlite")).unwrap(),
            Box::new(SemSaldos),
        );
        let id = IdOcorrencia {
            recorrente: alvo,
            competencia: Competencia { ano: 2026, mes: 11 },
            parcela: None,
        };
        s.aplicar(
            Alteracao::Conciliar {
                conciliacao: Conciliacao {
                    ocorrencia: id.clone(),
                    movimento: "pluggy:txn_ficticio".into(),
                    valor: Centavos(60_000),
                    data: d(2026, 11, 24),
                    confirmada: true,
                },
            },
            Autor::Usuario,
        )
        .unwrap();
        drop(s);
        let mut p = plano(cofre.path());
        let l = a_ocorrencia(&p);
        assert_eq!(l.estado, EstadoDaLinha::Conciliada);
        // A prova do banco entra sem dado pessoal: só tipo, data e valor.
        assert_eq!(l.provas.len(), 1);
        assert_eq!(l.provas[0].tipo, "pluggy", "o movimento é do Pluggy");
        assert_eq!(l.provas[0].valor, Some(60_000));
        let r = p
            .desfazer_pagamento(AcaoDeDesfazer {
                acao_id: "acao-1".to_owned(),
                ocorrencia: l.id.clone(),
                revisao: l.revisao.clone(),
                pagamento: String::new(),
            })
            .unwrap();
        assert!(matches!(
            r,
            ResultadoDaAcao::Recusada {
                motivo: MotivoDaRecusa::Conciliada,
                ..
            }
        ));
        let s = PlanejamentoSqlite::novo(
            Banco::abrir(cofre.path().join("planejamento.sqlite")).unwrap(),
            Box::new(SemSaldos),
        );
        let itens = s.para_resolver().unwrap();
        assert_eq!(itens.len(), 1);
        assert_eq!(itens[0].motivo, "o banco diz que pagou");
    }

    #[test]
    fn so_o_comprovante_vira_prova_de_documento() {
        use sbf_planejamento::AlvoDoDocumento;
        let (cofre, alvo) = cofre_com_diarista();
        let mut s = PlanejamentoSqlite::novo(
            Banco::abrir(cofre.path().join("planejamento.sqlite")).unwrap(),
            Box::new(SemSaldos),
        );
        let id = IdOcorrencia {
            recorrente: alvo,
            competencia: Competencia { ano: 2026, mes: 11 },
            parcela: None,
        };
        for (hash, tipo) in [
            ("aa", TipoDeDocumento::Comprovante),
            ("bb", TipoDeDocumento::Boleto),
            ("cc", TipoDeDocumento::Contrato),
        ] {
            s.aplicar(
                Alteracao::VincularDocumento {
                    alvo: AlvoDoDocumento::Ocorrencia { id: id.clone() },
                    sha256: hash.into(),
                    tipo_documento: tipo,
                    nome: format!("{hash}.pdf"),
                    data: Some(d(2026, 11, 24)),
                },
                Autor::Usuario,
            )
            .unwrap();
        }
        drop(s);
        let l = a_ocorrencia(&plano(cofre.path()));
        assert_eq!(l.provas.len(), 1, "{:?}", l.provas);
        assert_eq!(l.provas[0].tipo, "comprovante");
        assert_eq!(l.provas[0].data, d(2026, 11, 24));
    }

    #[test]
    fn linha_de_extrato_vira_prova_extrato_e_comprovante_sem_data_leva_a_do_vinculo() {
        use sbf_planejamento::AlvoDoDocumento;
        let (cofre, alvo) = cofre_com_diarista();
        let mut s = PlanejamentoSqlite::novo(
            Banco::abrir(cofre.path().join("planejamento.sqlite")).unwrap(),
            Box::new(SemSaldos),
        );
        let id = IdOcorrencia {
            recorrente: alvo,
            competencia: Competencia { ano: 2026, mes: 11 },
            parcela: None,
        };
        s.aplicar(
            Alteracao::Conciliar {
                conciliacao: Conciliacao {
                    ocorrencia: id.clone(),
                    movimento: "mov_do_extrato_ficticio".into(),
                    valor: Centavos(60_000),
                    data: d(2026, 11, 24),
                    confirmada: true,
                },
            },
            Autor::Usuario,
        )
        .unwrap();
        s.aplicar(
            Alteracao::VincularDocumento {
                alvo: AlvoDoDocumento::Ocorrencia { id },
                sha256: "aa".into(),
                tipo_documento: TipoDeDocumento::Comprovante,
                nome: "sem-data.pdf".into(),
                data: None,
            },
            Autor::Usuario,
        )
        .unwrap();
        drop(s);
        let l = a_ocorrencia(&plano(cofre.path()));
        let tipos: Vec<&str> = l.provas.iter().map(|p| p.tipo.as_str()).collect();
        assert!(tipos.contains(&"extrato"), "{tipos:?}");
        assert!(
            tipos.contains(&"comprovante"),
            "o comprovante sem data não é descartado: {tipos:?}"
        );
    }

    // ---------------------------------------------------------------- o ensaio sem rede

    fn bytes_do_banco(cofre: &std::path::Path) -> Vec<u8> {
        std::fs::read(cofre.join("planejamento.sqlite")).unwrap()
    }

    fn nomes_na_pasta(cofre: &std::path::Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(cofre)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn o_ensaio_imprime_os_cards_e_os_detalhes_do_corrente_sem_escrever_no_banco() {
        let (cofre, _) = cofre_com_diarista();
        let antes = (bytes_do_banco(cofre.path()), nomes_na_pasta(cofre.path()));
        let telas = telas_do_ensaio(cofre.path(), HOJE, 1_796_139_000_000).unwrap();
        let ids: Vec<&str> = telas
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["screenId"].as_str().unwrap())
            .collect();
        // O detalhe da ocorrência do ciclo corrente (a de outubro mora num ciclo antigo e abre
        // sob demanda), a Tela de propostas da Rita e os cards da janela (o compromisso começa em
        // outubro: o primeiro ciclo com dado é o 2026-09, então só 2 antes do corrente + 6 depois
        // + ele), o corrente por último.
        assert_eq!(ids.len(), 1 + 1 + 9, "{ids:?}");
        assert_eq!(*ids.last().unwrap(), "ciclo-2026-11");
        assert_eq!(ids[1], "propostas");
        assert!(ids[0].starts_with("oc-"));
        assert!(telas.to_string().contains("Diarista"));
        // O banco e a pasta ficaram exatamente como estavam (nem `-wal` nem `-shm` sobraram).
        let depois = (bytes_do_banco(cofre.path()), nomes_na_pasta(cofre.path()));
        assert_eq!(depois.1, antes.1, "arquivos na pasta");
        assert!(depois.0 == antes.0, "o banco mudou");
    }

    #[test]
    fn o_ensaio_recusa_banco_em_versao_velha_sem_migrar() {
        let (cofre, _) = cofre_com_diarista();
        let c = rusqlite::Connection::open(cofre.path().join("planejamento.sqlite")).unwrap();
        c.pragma_update(None, "user_version", 9).unwrap();
        drop(c);
        let antes = (bytes_do_banco(cofre.path()), nomes_na_pasta(cofre.path()));
        let erro = telas_do_ensaio(cofre.path(), HOJE, 1).unwrap_err();
        assert!(erro.contains("rode antes numa cópia"), "{erro}");
        assert!(erro.contains('9'), "{erro}");
        let depois = (bytes_do_banco(cofre.path()), nomes_na_pasta(cofre.path()));
        assert_eq!(depois.1, antes.1, "arquivos na pasta");
        assert!(depois.0 == antes.0, "o banco mudou");
    }

    #[test]
    fn o_ensaio_sem_banco_diz_que_nao_ha_planejamento_e_nao_cria_nada() {
        let d = tempfile::tempdir().unwrap();
        let erro = telas_do_ensaio(d.path(), HOJE, 1).unwrap_err();
        assert!(erro.contains("planejamento.sqlite"), "{erro}");
        assert!(nomes_na_pasta(d.path()).is_empty());
    }

    // ---------------------------------------------------------------- credencial por stdin

    #[test]
    fn a_credencial_por_stdin_sao_duas_linhas_client_id_e_segredo() {
        let mut entrada: &[u8] = b"cli_ficticio\nsegredo-ficticio\n";
        let (id, segredo) = credencial_do_stdin(&mut entrada).unwrap();
        assert_eq!(
            (id.as_str(), segredo.as_str()),
            ("cli_ficticio", "segredo-ficticio")
        );
        // Fim de linha do Windows e espaços nas pontas não entram.
        let mut entrada: &[u8] = b" cli_x \r\nsegredo-y\r\n";
        let (id, segredo) = credencial_do_stdin(&mut entrada).unwrap();
        assert_eq!((id.as_str(), segredo.as_str()), ("cli_x", "segredo-y"));
        for ruim in [&b""[..], b"so-o-id\n", b"\nsegredo\n", b"id\n\n"] {
            let mut e = ruim;
            assert!(credencial_do_stdin(&mut e).is_err(), "{ruim:?}");
        }
    }

    #[test]
    fn ativar_liga_e_desliga_so_hub_ativo_e_guarda_o_resto_do_worker_json() {
        let pasta = tempfile::tempdir().unwrap();
        let arq = pasta.path().join("worker.json");
        std::fs::write(&arq, br#"{"reconciliar_minutos": 7}"#).unwrap();
        ativar_em(&arq, true).unwrap();
        let c = Config::carregar(&arq).unwrap();
        assert!(c.hub.ativo);
        let bruto: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&arq).unwrap()).unwrap();
        assert_eq!(bruto["reconciliar_minutos"], 7);
        ativar_em(&arq, false).unwrap();
        assert!(!Config::carregar(&arq).unwrap().hub.ativo);
        // Sem o arquivo, cria com os padrões.
        let novo = pasta.path().join("outro.json");
        ativar_em(&novo, true).unwrap();
        assert!(Config::carregar(&novo).unwrap().hub.ativo);
    }

    #[test]
    fn a_linha_de_comando_do_ensaio_le_inventario_e_hoje() {
        let args = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let (cofre, hoje) =
            opcoes_do_ensaio(&args(&["--inventario", "/x", "--hoje", "2026-12-01"])).unwrap();
        assert_eq!((cofre, hoje), (PathBuf::from("/x"), Some(d(2026, 12, 1))));
        assert!(opcoes_do_ensaio(&args(&["--hoje", "2026-12-01"])).is_err());
        assert!(opcoes_do_ensaio(&args(&["--inventario", "/x", "--hoje", "ontem"])).is_err());
        assert!(opcoes_do_ensaio(&args(&["--inventario", "/x", "--zzz"])).is_err());
    }

    #[test]
    fn cofre_sem_banco_legivel_e_plano_indisponivel_e_nao_pane() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("planejamento.sqlite"), b"isto nao e um banco").unwrap();
        let p = plano(d.path());
        assert_eq!(
            p.visao_do_ciclo(ciclo_de_hoje(), HOJE).unwrap_err(),
            ErroDoPlano::Indisponivel
        );
    }

    #[test]
    fn estado_desligado_diz_como_ligar_e_nao_mostra_segredo() {
        let l = linhas_do_estado(&Config::default(), false, None, 1_000);
        assert_eq!(l[0], "ativo: não");
        assert!(l[3].contains("sbf hub credencial"));
        assert!(l[4].starts_with("ponte: desligada"));
        assert!(!l.join("\n").to_lowercase().contains("secret"));
    }

    #[test]
    fn estado_ligado_mostra_o_que_a_ponte_diz() {
        let mut config = Config::default();
        config.hub.ativo = true;
        let agora_s = 1_796_139_000;
        let e = EstadoDoWorker {
            pid: std::process::id(),
            atualizado_em: agora_s,
            hub: Some(EstadoDaPonte::Desconectada {
                motivo: "credencial recusada".to_owned(),
            }),
            ..EstadoDoWorker::default()
        };
        let l = linhas_do_estado(&config, true, Some(&e), agora_s);
        assert_eq!(l[0], "ativo: sim");
        assert_eq!(l[4], "ponte: desconectada: credencial recusada");
        let parado = linhas_do_estado(&config, true, None, agora_s);
        assert_eq!(parado[4], "ponte: worker parado");
    }

    #[test]
    fn um_empate_vira_decisao_responde_uma_vez_e_se_desfaz_pelo_adaptador() {
        use sbf_hub::{AcaoDeDecidir, AcaoDeDesfazerDecisao, MotivoDaDecisao, RespostaDoHub};
        use sbf_planejamento::{EstadoDoVigia, Procura, Quem, Vigia};

        let (cofre, id) = cofre_com_diarista();
        let p = plano(cofre.path());
        assert!(
            p.decisoes(HOJE).unwrap().perguntas.is_empty(),
            "sem vigias, nada"
        );

        let mut s = PlanejamentoSqlite::novo(
            Banco::abrir(cofre.path().join("planejamento.sqlite")).unwrap(),
            Box::new(SemSaldos),
        );
        s.aplicar(
            Alteracao::DefinirVigias {
                recorrente: id,
                desde: Competencia { ano: 2026, mes: 10 },
                vigias: Some(vec![Vigia {
                    id: "v1".into(),
                    estado: EstadoDoVigia::Rascunho,
                    procura: Procura::Banco {
                        conta: None,
                        quem: Quem {
                            texto: Some("diarista exemplo".into()),
                            ..Quem::default()
                        },
                    },
                    faixa: None,
                }]),
            },
            Autor::Usuario,
        )
        .unwrap();

        let mut p = plano(cofre.path());
        let d_ = p.decisoes(HOJE).unwrap();
        assert_eq!(d_.perguntas.len(), 1);
        assert_eq!(d_.perguntas[0].motivo, MotivoDaDecisao::Rascunho);
        let acao = AcaoDeDecidir {
            acao_id: "a1".into(),
            pergunta: d_.perguntas[0].id.clone(),
            resposta: RespostaDoHub::Ativar,
            hoje: HOJE,
        };
        let r = p.decidir(acao.clone()).unwrap();
        assert!(matches!(r, ResultadoDaAcao::Aplicada { .. }), "{r:?}");
        let r = p.decidir(acao).unwrap();
        assert!(matches!(r, ResultadoDaAcao::JaAplicada { .. }), "{r:?}");
        let d_ = p.decisoes(HOJE).unwrap();
        assert!(d_.perguntas.is_empty());
        assert_eq!(d_.respondidas.len(), 1);
        let r = p
            .desfazer_decisao(AcaoDeDesfazerDecisao {
                acao_id: "d1".into(),
                alteracao: d_.respondidas[0].alteracao.clone(),
            })
            .unwrap();
        assert!(matches!(r, ResultadoDaAcao::Aplicada { .. }), "{r:?}");
        assert_eq!(p.decisoes(HOJE).unwrap().perguntas.len(), 1);
    }

    #[test]
    fn coleta_parada_com_vigia_do_banco_marca_a_linha_vencida_e_sem_vigia_nao() {
        use sbf_planejamento::{EstadoDoVigia, Procura, Quem, Vigia};

        let (cofre, id) = cofre_com_diarista();
        let dados = cofre.path().join("dados-de-teste");
        std::fs::create_dir(&dados).unwrap();
        // Dado de 2026-11-20 12:00 UTC: cinco dias antes de HOJE.
        let estado = sbf_worker::estado::EstadoDoWorker {
            fontes: std::collections::BTreeMap::from([(
                "pluggy".to_owned(),
                sbf_worker::estado::EstadoDaFonte {
                    dado_ate: Some(1_795_176_000),
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        std::fs::write(
            dados.join("worker-estado.json"),
            serde_json::to_string(&estado).unwrap(),
        )
        .unwrap();
        let p = plano(cofre.path());
        // A de outubro (dia 28) está em atraso no ciclo anterior.
        let anterior = ciclo_de_hoje().anterior();
        let sem = p.visao_do_ciclo(anterior, HOJE).unwrap();
        assert_eq!(sem.linhas[0].banco_cego, None, "sem vigia, nada muda");

        let mut s = PlanejamentoSqlite::novo(
            Banco::abrir(cofre.path().join("planejamento.sqlite")).unwrap(),
            Box::new(SemSaldos),
        );
        s.aplicar(
            Alteracao::DefinirVigias {
                recorrente: id,
                desde: Competencia { ano: 2026, mes: 10 },
                vigias: Some(vec![Vigia {
                    id: "v1".into(),
                    estado: EstadoDoVigia::Ativo,
                    procura: Procura::Banco {
                        conta: None,
                        quem: Quem {
                            texto: Some("diarista exemplo".into()),
                            ..Quem::default()
                        },
                    },
                    faixa: None,
                }]),
            },
            Autor::Usuario,
        )
        .unwrap();
        let com = p.visao_do_ciclo(anterior, HOJE).unwrap();
        assert_eq!(
            com.linhas[0].banco_cego,
            Some(sbf_hub::BancoCego { dias: Some(5) })
        );
        // A que ainda vai vencer (28/11) não insinua atraso nem precisa da frase.
        let atual = p.visao_do_ciclo(ciclo_de_hoje(), HOJE).unwrap();
        assert_eq!(atual.linhas[0].banco_cego, None);
    }

    #[test]
    fn as_perguntas_tem_o_mesmo_id_no_pc_e_no_hub_e_so_se_recalculam_quando_muda() {
        use sbf_inventario::caixa_de_entrada::{self as caixa, Canal, Chegada, Estado, Leitura};
        use sbf_planejamento::{EstadoDoVigia, Procura, Quem, Vigia};

        let (cofre, id) = cofre_com_diarista();
        let caminho = cofre.path().join("inventario.sqlite");
        let mut inventario = sbf_inventario::banco::Inventario::abrir(&caminho).unwrap();
        inventario
            .migrar(cofre.path().join("antes.sqlite"))
            .unwrap();
        let chegou = |hash: &str| {
            caixa::registrar(
                &rusqlite::Connection::open(&caminho).unwrap(),
                &Leitura {
                    content_hash: hash.repeat(64),
                    nome: format!("documento-ficticio-{hash}.pdf"),
                    tipo: None,
                    resumo: None,
                    estado: Estado::NaoReconhecido,
                },
                &Chegada {
                    canal: Canal::Telegram,
                    reabrir: false,
                },
            )
            .unwrap();
        };
        chegou("a");
        let arquivo = cofre.path().join("planejamento.sqlite");
        let mut s = PlanejamentoSqlite::novo(Banco::abrir(&arquivo).unwrap(), Box::new(SemSaldos));
        s.aplicar(
            Alteracao::DefinirVigias {
                recorrente: id,
                desde: Competencia { ano: 2026, mes: 10 },
                vigias: Some(vec![Vigia {
                    id: "v1".into(),
                    estado: EstadoDoVigia::Rascunho,
                    procura: Procura::Banco {
                        conta: None,
                        quem: Quem {
                            texto: Some("diarista exemplo".into()),
                            ..Quem::default()
                        },
                    },
                    faixa: None,
                }]),
            },
            Autor::Usuario,
        )
        .unwrap();
        drop(s);

        let p = plano(cofre.path());
        let ids_do_hub = |p: &PlanoDoHubSqlite| -> std::collections::BTreeSet<String> {
            let d = p.decisoes(HOJE).unwrap();
            d.perguntas.into_iter().map(|q| q.id).collect()
        };
        let ids_do_pc = || -> std::collections::BTreeSet<String> {
            crate::vigias::abrir(&arquivo, cofre.path())
                .unwrap()
                .perguntas(HOJE)
                .unwrap()
                .into_iter()
                .map(|q| q.id)
                .collect()
        };
        let primeiras = ids_do_hub(&p);
        assert_eq!(primeiras, ids_do_pc());
        assert_eq!(primeiras.len(), 2, "o rascunho e o documento sem dono");
        for _ in 0..3 {
            assert_eq!(ids_do_hub(&p), primeiras);
        }
        assert_eq!(p.guardadas.borrow().calculos, 1);

        chegou("b");
        let depois = ids_do_hub(&p);
        assert_eq!(depois, ids_do_pc());
        assert_eq!(depois.len(), 3);
        assert_eq!(p.guardadas.borrow().calculos, 2);
    }
}
