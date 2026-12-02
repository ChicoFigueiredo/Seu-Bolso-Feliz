//! `sbf hub`: a ponte com o Chico Hub (spec 18, ADR-023).
//!
//! ```text
//! sbf hub credencial [--apagar]   guarda (ou apaga) o client_id e o segredo M2M no chaveiro
//! sbf hub estado                  o que está ligado, a credencial e o estado da ponte
//! sbf hub manifesto               imprime o manifesto do plugin (para o registro no Hub)
//! ```
//!
//! A credencial vive no Chaveiro (`conexao:hub/client_id` e `conexao:hub/client_secret`), nunca em
//! `worker.json`. O segredo nunca vai a argv, log nem saída: `credencial` o lê sem eco. Quem liga
//! a ponte é `hub.ativo` em `worker.json`; o `sbf worker` a sobe numa thread própria.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use sbf_chaveiro::{Chaveiro, Segredo};
use sbf_hub::Credenciais;
use sbf_hub::manifesto::MANIFESTO;
use sbf_hub::plano::{
    AcaoDeDesfazer, AcaoDeInformar, ErroDoPlano, EstadoDaLinha, LinhaDoHub, MotivoDaRecusa,
    PagamentoDoHub, PlanoDoHub, ProvaDoHub, ResultadoDaAcao, VisaoDoCiclo,
};
use sbf_livro::Data;
use sbf_planejamento::{
    Autor, Centavos, ErroDoPlanejamento, EstadoDaOcorrencia, IdOcorrencia,
    MotivoDaRecusa as MotivoDoPlano, OcorrenciaDoHub, OrigemDoPagamento, PlanejamentoSqlite,
    ProvaDoHub as ProvaDoPlano, ResultadoDoHub, TipoDeDocumento,
};
use sbf_worker::config::Config;
use sbf_worker::estado::{EstadoDoWorker, agora};
use sbf_worker::laco::PreparoDoHub;

/// O rótulo (sob `conexao:`) do `client_id` da credencial M2M.
pub const ROTULO_DO_CLIENT_ID: &str = "hub/client_id";
/// O rótulo (sob `conexao:`) do segredo da credencial M2M.
pub const ROTULO_DO_SEGREDO: &str = "hub/client_secret";

const USO: &str = "uso: sbf hub credencial [--apagar] | estado | manifesto";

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
///   provam pagamento), e sem data ele fica de fora (não se inventa data). Cada conciliação
///   confirmada vira a prova `extrato` com data e valor, sem o id do movimento;
/// - autor: sempre [`Autor::Hub`]; origem do pagamento: [`OrigemDoPagamento::Manual`].
pub struct PlanoDoHubSqlite {
    cofre: PathBuf,
    hoje: Box<dyn Fn() -> Data + Send>,
}

impl PlanoDoHubSqlite {
    /// O plano do `cofre`; `hoje` dá o dia de São Paulo (injetado nos testes).
    pub fn novo(cofre: PathBuf, hoje: impl Fn() -> Data + Send + 'static) -> Self {
        Self {
            cofre,
            hoje: Box::new(hoje),
        }
    }

    fn abrir(&self) -> Result<PlanejamentoSqlite, ErroDoPlano> {
        let banco = sbf_planejamento::Banco::abrir(self.cofre.join("planejamento.sqlite"))
            .map_err(erro_do_plano)?;
        Ok(crate::script::com_calculo(
            PlanejamentoSqlite::novo(banco, crate::mcp::saldos_do_cofre(&self.cofre))
                .com_movimentos(crate::mcp::movimentos_do_cofre(&self.cofre)),
        ))
    }
}

fn erro_do_plano(e: ErroDoPlanejamento) -> ErroDoPlano {
    match e {
        ErroDoPlanejamento::Banco(_) => ErroDoPlano::Indisponivel,
        _ => ErroDoPlano::Interno,
    }
}

fn estado_da_linha(e: EstadoDaOcorrencia) -> EstadoDaLinha {
    match e {
        EstadoDaOcorrencia::Prevista
        | EstadoDaOcorrencia::SuprimidaPorPausa
        | EstadoDaOcorrencia::SuprimidaPorCancelamento => EstadoDaLinha::Prevista,
        EstadoDaOcorrencia::PagoInformado => EstadoDaLinha::PagoInformado,
        EstadoDaOcorrencia::Parcial => EstadoDaLinha::Parcial,
        EstadoDaOcorrencia::Conciliada | EstadoDaOcorrencia::Dispensada => {
            EstadoDaLinha::Conciliada
        }
        EstadoDaOcorrencia::EmAtraso => EstadoDaLinha::EmAtraso,
        EstadoDaOcorrencia::Adiada => EstadoDaLinha::Adiada,
    }
}

fn linha_do_hub(o: OcorrenciaDoHub) -> LinhaDoHub {
    let provas = o
        .provas
        .into_iter()
        .filter_map(|p| match p {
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
            ProvaDoPlano::Conciliacao { data, valor } => Some(ProvaDoHub {
                tipo: "extrato".to_owned(),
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
    }
}

fn resultado_da_acao(r: ResultadoDoHub) -> ResultadoDaAcao {
    match r {
        ResultadoDoHub::Aplicada { mensagem, .. } => ResultadoDaAcao::Aplicada { mensagem },
        ResultadoDoHub::JaAplicada { mensagem } => ResultadoDaAcao::JaAplicada { mensagem },
        // A frase do motivo é da ponte (`despacho`): o plano não escreve texto de tela.
        ResultadoDoHub::Recusada { motivo } => ResultadoDaAcao::Recusada {
            motivo: motivo_da_recusa(motivo),
            mensagem: String::new(),
        },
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
    fn visao(&self, hoje: Data) -> Result<VisaoDoCiclo, ErroDoPlano> {
        let v = self
            .abrir()?
            .visao_para_o_hub(hoje)
            .map_err(erro_do_plano)?;
        Ok(VisaoDoCiclo {
            inicio: v.ciclo.inicio,
            fim: v.ciclo.fim,
            linhas: v.no_ciclo.into_iter().map(linha_do_hub).collect(),
            atrasadas_de_antes: v.em_atraso_de_antes.into_iter().map(linha_do_hub).collect(),
        })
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

/// O que o worker precisa para subir a ponte. Só abre o chaveiro quando o worker pede (`hub.ativo`).
#[must_use]
pub fn preparo(cofre: &Path) -> PreparoDoHub {
    PreparoDoHub {
        credenciais: Chaveiro::abrir_na_pasta_padrao()
            .ok()
            .and_then(|c| credenciais_do_chaveiro(&c)),
        plano: plano_do_hub(cofre),
    }
}

fn pasta_de_dados() -> Result<PathBuf, String> {
    sbf_chaveiro::pasta_de_dados_do_app().map_err(|e| e.to_string())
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
    chaveiro
        .guardar_segredo_de_conexao(ROTULO_DO_CLIENT_ID, Segredo::novo(id.as_str()))
        .map_err(|e| e.to_string())?;
    chaveiro
        .guardar_segredo_de_conexao(ROTULO_DO_SEGREDO, Segredo::novo(segredo.as_str()))
        .map_err(|e| e.to_string())?;
    println!("credencial do Chico Hub guardada no chaveiro.");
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

/// `sbf hub ...`.
pub fn rodar(args: &[String]) -> ExitCode {
    let r = match args.first().map(String::as_str) {
        Some("credencial") => cmd_credencial(&args[1..]),
        Some("estado") => cmd_estado(),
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

    #[test]
    fn o_manifesto_impresso_e_o_do_plugin() {
        let m: serde_json::Value = serde_json::from_str(MANIFESTO).unwrap();
        assert_eq!(m["id"], "br.chico.seu-bolso-feliz");
        assert_eq!(m["homeScreen"], "falta-pagar");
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

    fn a_ocorrencia(p: &PlanoDoHubSqlite) -> sbf_hub::LinhaDoHub {
        p.visao(HOJE).unwrap().linhas.remove(0)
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
        let v = plano(cofre.path()).visao(HOJE).unwrap();
        assert_eq!(v.inicio, d(2026, 11, 20));
        assert_eq!(v.fim, d(2026, 12, 19));
        // O compromisso começa em outubro: a de outubro segue devida, de antes do ciclo.
        assert_eq!(v.atrasadas_de_antes.len(), 1);
        assert_eq!(v.atrasadas_de_antes[0].vencimento, d(2026, 10, 28));
        assert_eq!(v.atrasadas_de_antes[0].estado, EstadoDaLinha::EmAtraso);
        let l = &v.linhas[0];
        assert_eq!(l.nome, "Diarista");
        assert_eq!(l.vencimento, d(2026, 11, 28));
        assert_eq!(l.previsto, Some(60_000));
        assert_eq!((l.informado, l.conciliado, l.falta), (0, 0, 60_000));
        assert_eq!(l.estado, EstadoDaLinha::Prevista);
        assert_eq!(l.centro.as_deref(), Some("Casa"));
        assert!(!l.revisao.is_empty());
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
        assert_eq!(l.provas[0].tipo, "extrato");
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
    fn cofre_sem_banco_legivel_e_plano_indisponivel_e_nao_pane() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("planejamento.sqlite"), b"isto nao e um banco").unwrap();
        let p = plano(d.path());
        assert_eq!(p.visao(HOJE).unwrap_err(), ErroDoPlano::Indisponivel);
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
}
