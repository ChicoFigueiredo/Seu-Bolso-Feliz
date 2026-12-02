//! O laço de uma ordem (spec 18, F2): fala com o provedor, executa as chamadas de ferramenta
//! (no máximo [`TETO_DE_CHAMADAS`], imposto aqui e não pelo modelo) e monta a resposta do que
//! de fato aconteceu.
//!
//! Privacidade (D10, ADR-015): tudo o que sai para o provedor passa por [`mascarar`], e a
//! linha de `saida_ia` (destinatário `rita-celular`, nível Parcial) é gravada ANTES de cada
//! envio; se não grava, nada é enviado.
//!
//! Reserva (D16): com erro, limite ou tempo esgotado do primeiro provedor, a MESMA conversa
//! segue pelo próximo, e dali em diante só por ele. Como o pagamento informado leva a chave
//! ordem + ocorrência, repetir uma chamada no segundo provedor não soma duas vezes.

use sbf_ia::{
    Consumo, ErroDeIa, Mensagem, NivelDeConfianca, PedidoDeConversa, RespostaDeConversa, Saida,
};

use crate::ordens::despacho::Despacho;
use crate::ordens::ferramentas::{FerramentasDaOrdem, definicoes};
use crate::ordens::mascara::mascarar;
use crate::ordens::prompt::{TETO_DE_CHAMADAS, instrucoes, mensagem_da_ordem};
use crate::ordens::provedores::CadeiaDeProvedores;
use crate::ordens::tipos::{
    Aplicada, CustoDaOrdem, ErroDaOrdem, NaturezaDaProposta, Opcao, Ordem, Pergunta,
    PropostaDaOrdem, RespostaDaOrdem,
};
use crate::prompt::saida_de_ferramenta;
use crate::registro::erro_de_registro;

/// Quem recebe o que sai: a Rita das ordens do celular (distinta da `rita` da janela).
pub const DESTINATARIO_DAS_ORDENS: &str = "rita-celular";

/// O registro do que sai (`saida_ia`): o de `sbf_ia`, o mesmo do inventário.
pub use sbf_ia::Registro as RegistroDeSaida;

const MAX_TOKENS_DA_RESPOSTA: u32 = 2000;
const MAX_CARACTERES_DA_ORDEM: usize = 4000;

fn soma(a: Consumo, b: Consumo) -> Consumo {
    Consumo {
        tokens_entrada: a.tokens_entrada + b.tokens_entrada,
        tokens_saida: a.tokens_saida + b.tokens_saida,
        custo_dezmilesimos_usd: a.custo_dezmilesimos_usd + b.custo_dezmilesimos_usd,
        nominal: a.nominal || b.nominal,
    }
}

/// O pedido como sai: nenhum texto sem passar pelo mascaramento.
fn mascarar_pedido(p: &PedidoDeConversa) -> PedidoDeConversa {
    let mensagens = p
        .mensagens
        .iter()
        .map(|m| match m {
            Mensagem::Sistema(t) => Mensagem::Sistema(mascarar(t)),
            Mensagem::Usuario(t) => Mensagem::Usuario(mascarar(t)),
            Mensagem::Assistente { texto, chamadas } => Mensagem::Assistente {
                texto: texto.as_deref().map(mascarar),
                chamadas: chamadas
                    .iter()
                    .map(|c| sbf_ia::ChamadaDeFerramenta {
                        id: c.id.clone(),
                        nome: c.nome.clone(),
                        argumentos: crate::ordens::mascara::mascarar_json(&c.argumentos),
                    })
                    .collect(),
            },
            Mensagem::Ferramenta { id, nome, conteudo } => Mensagem::Ferramenta {
                id: id.clone(),
                nome: nome.clone(),
                conteudo: mascarar(conteudo),
            },
        })
        .collect();
    PedidoDeConversa {
        mensagens,
        ferramentas: p.ferramentas.clone(),
        max_tokens_saida: p.max_tokens_saida,
    }
}

fn bytes_do_pedido(p: &PedidoDeConversa) -> u64 {
    let n: usize = p
        .mensagens
        .iter()
        .map(|m| match m {
            Mensagem::Sistema(t) | Mensagem::Usuario(t) => t.len(),
            Mensagem::Assistente { texto, chamadas } => {
                texto.as_ref().map_or(0, String::len)
                    + chamadas
                        .iter()
                        .map(|c| c.argumentos.to_string().len())
                        .sum::<usize>()
            }
            Mensagem::Ferramenta { conteudo, .. } => conteudo.len(),
        })
        .sum();
    u64::try_from(n).unwrap_or(u64::MAX)
}

#[derive(Default)]
struct Uso {
    consumo: Consumo,
    sem_custo: bool,
    chamadas_ao_modelo: u32,
    /// O índice do provedor em uso na cadeia.
    elo: usize,
    usou_reserva: bool,
}

/// Um passo com o modelo: registra, envia e, se o provedor falha, tenta o próximo da cadeia.
fn conversar(
    cadeia: &CadeiaDeProvedores,
    uso: &mut Uso,
    pedido: &PedidoDeConversa,
    registro: &mut dyn RegistroDeSaida,
) -> Result<RespostaDeConversa, ErroDaOrdem> {
    let saindo = mascarar_pedido(pedido);
    let bytes = bytes_do_pedido(&saindo);
    let mut motivo = String::from("nenhum provedor configurado");
    while let Some(p) = cadeia.elos().get(uso.elo) {
        // ADR-015: a linha de `saida_ia` vai ANTES do envio. Sem ela, nada sai, e não adianta
        // trocar de provedor: o registro é o mesmo.
        let linha = registro
            .abrir_saida(&Saida {
                destinatario: DESTINATARIO_DAS_ORDENS.to_owned(),
                provedor: p.nome(),
                modelo: p.modelo(),
                nivel: NivelDeConfianca::Parcial,
                bytes_enviados: bytes,
                consumo: Consumo::default(),
                quando: sbf_ia::agora_rfc3339(),
            })
            .map_err(|e| ErroDaOrdem::SemRegistro(erro_de_registro(&e.to_string()).to_string()))?;
        uso.chamadas_ao_modelo += 1;
        match p.conversar(&saindo, cadeia.cancelar()) {
            Ok(r) => {
                if let Some(id) = linha {
                    let _ = registro.fechar_saida(id, r.consumo);
                }
                uso.consumo = soma(uso.consumo, r.consumo);
                uso.sem_custo |= r.custo_ausente;
                return Ok(r);
            }
            Err(ErroDeIa::Interrompido) => return Err(ErroDaOrdem::Interrompida),
            Err(e) => {
                motivo = e.to_string();
                uso.elo += 1;
                uso.usou_reserva = true;
            }
        }
    }
    Err(ErroDaOrdem::Provedor(motivo))
}

/// Por que o laço parou.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Parada {
    Respondeu,
    Perguntou,
    Teto,
    Falhou,
}

fn validar(ordem: &Ordem) -> Result<(), ErroDaOrdem> {
    if ordem.id.trim().is_empty() {
        return Err(ErroDaOrdem::Invalida("falta o id da ordem".to_owned()));
    }
    if ordem.texto.trim().is_empty() {
        return Err(ErroDaOrdem::Invalida("a ordem está vazia".to_owned()));
    }
    if ordem.texto.chars().count() > MAX_CARACTERES_DA_ORDEM {
        return Err(ErroDaOrdem::Invalida(format!(
            "a ordem passa de {MAX_CARACTERES_DA_ORDEM} caracteres"
        )));
    }
    Ok(())
}

/// Processa uma ordem: o que a Rita aplica, o que propõe e o que pergunta. Nada que a ordem,
/// um documento ou uma saída de ferramenta diga amplia a lista de ferramentas.
///
/// A mensagem da resposta é montada do que de fato aconteceu (as alterações aplicadas e as
/// propostas gravadas), não do que o modelo escreve.
///
/// # Errors
/// - [`ErroDaOrdem::Invalida`]: ordem vazia ou grande demais;
/// - [`ErroDaOrdem::SemRegistro`]: `saida_ia` não gravou, então nada foi enviado;
/// - [`ErroDaOrdem::Provedor`]: nenhum provedor respondeu **e nada foi feito** (se algo já
///   tinha sido aplicado, proposto ou perguntado, volta `Ok` dizendo que parou);
/// - [`ErroDaOrdem::Interrompida`]: o botão Parar.
pub fn processar(
    ordem: &Ordem,
    ferramentas: &mut dyn FerramentasDaOrdem,
    provedores: &CadeiaDeProvedores,
    registro: &mut dyn RegistroDeSaida,
) -> Result<RespostaDaOrdem, ErroDaOrdem> {
    validar(ordem)?;
    let mut despacho = Despacho::novo(ordem, ferramentas);
    let mut mensagens = vec![
        Mensagem::Sistema(instrucoes()),
        Mensagem::Usuario(mensagem_da_ordem(ordem)),
    ];
    let definicoes = definicoes();
    let mut uso = Uso::default();
    let mut feitas: u32 = 0;
    let mut ultimo_texto = String::new();
    let mut falha: Option<ErroDaOrdem> = None;

    let parada = loop {
        let pedido = PedidoDeConversa {
            mensagens: mensagens.clone(),
            ferramentas: definicoes.clone(),
            max_tokens_saida: MAX_TOKENS_DA_RESPOSTA,
        };
        let resposta = match conversar(provedores, &mut uso, &pedido, registro) {
            Ok(r) => r,
            Err(e @ (ErroDaOrdem::SemRegistro(_) | ErroDaOrdem::Interrompida)) => {
                if despacho.aplicadas.is_empty()
                    && despacho.propostas.is_empty()
                    && despacho.perguntas.is_empty()
                {
                    return Err(e);
                }
                falha = Some(e);
                break Parada::Falhou;
            }
            Err(e) => {
                falha = Some(e);
                break Parada::Falhou;
            }
        };
        if let Some(t) = &resposta.texto {
            ultimo_texto.clone_from(t);
        }
        if resposta.chamadas.is_empty() {
            break Parada::Respondeu;
        }
        mensagens.push(Mensagem::Assistente {
            texto: resposta.texto.clone(),
            chamadas: resposta.chamadas.clone(),
        });
        for c in &resposta.chamadas {
            let saida = if feitas >= TETO_DE_CHAMADAS {
                format!(
                    "{{\"erro\":\"teto de {TETO_DE_CHAMADAS} chamadas de ferramenta por ordem atingido: esta chamada não foi executada\"}}"
                )
            } else {
                feitas += 1;
                despacho.executar(&c.nome, &c.argumentos).texto
            };
            mensagens.push(Mensagem::Ferramenta {
                id: c.id.clone(),
                nome: c.nome.clone(),
                conteudo: saida_de_ferramenta(&c.nome, &mascarar(&saida)),
            });
        }
        if !despacho.perguntas.is_empty() {
            break Parada::Perguntou;
        }
        if feitas >= TETO_DE_CHAMADAS {
            break Parada::Teto;
        }
    };

    if parada == Parada::Falhou
        && despacho.aplicadas.is_empty()
        && despacho.propostas.is_empty()
        && despacho.perguntas.is_empty()
        && let Some(e) = falha
    {
        return Err(e);
    }

    let aplicadas: Vec<Aplicada> = despacho
        .aplicadas
        .iter()
        .map(|a| Aplicada {
            alteracao_id: a.alteracao_id.clone(),
            descricao: mascarar(&a.descricao),
        })
        .collect();
    let propostas: Vec<PropostaDaOrdem> = despacho
        .propostas
        .iter()
        .map(|p| PropostaDaOrdem {
            proposta_id: p.proposta_id.clone(),
            descricao: mascarar(&p.descricao),
            sugeridos: p.sugeridos.clone(),
            natureza: p.natureza,
        })
        .collect();
    let perguntas: Vec<Pergunta> = despacho
        .perguntas
        .iter()
        .map(|p| Pergunta {
            id: p.id.clone(),
            texto: mascarar(&p.texto),
            opcoes: p
                .opcoes
                .iter()
                .map(|o| Opcao {
                    id: o.id.clone(),
                    rotulo: mascarar(&o.rotulo),
                })
                .collect(),
        })
        .collect();

    let mensagem = montar_mensagem(
        &aplicadas,
        &propostas,
        &perguntas,
        parada,
        falha.as_ref(),
        despacho.comprovante_nao_lido,
        &mascarar(ultimo_texto.trim()),
    );
    let ultimo = provedores
        .elos()
        .get(uso.elo.min(provedores.elos().len().saturating_sub(1)));
    Ok(RespostaDaOrdem {
        mensagem,
        aplicadas,
        propostas,
        perguntas,
        custo: CustoDaOrdem {
            tokens_entrada: uso.consumo.tokens_entrada,
            tokens_saida: uso.consumo.tokens_saida,
            custo_dezmilesimos_usd: uso.consumo.custo_dezmilesimos_usd,
            natureza: sbf_ia::NaturezaDoCusto::do_pedido(
                ultimo.map_or(sbf_ia::NaturezaDoCusto::Zero, |p| p.natureza_do_custo()),
                uso.sem_custo,
            ),
            provedor: ultimo.map(|p| p.nome()).unwrap_or_default(),
            modelo: ultimo.map(|p| p.modelo()).unwrap_or_default(),
            usou_reserva: uso.usou_reserva,
            chamadas_ao_modelo: uso.chamadas_ao_modelo,
            chamadas_de_ferramenta: feitas,
        },
    })
}

fn montar_mensagem(
    aplicadas: &[Aplicada],
    propostas: &[PropostaDaOrdem],
    perguntas: &[Pergunta],
    parada: Parada,
    falha: Option<&ErroDaOrdem>,
    comprovante_nao_lido: bool,
    fala_do_modelo: &str,
) -> String {
    let mut partes: Vec<String> = Vec::new();
    if !aplicadas.is_empty() {
        let itens: Vec<String> = aplicadas
            .iter()
            .map(|a| format!("- {}", a.descricao))
            .collect();
        partes.push(format!(
            "Apliquei (dá para desfazer):\n{}",
            itens.join("\n")
        ));
    }
    let (rascunhos, a_aprovar): (Vec<&PropostaDaOrdem>, Vec<&PropostaDaOrdem>) = propostas
        .iter()
        .partition(|p| p.natureza == NaturezaDaProposta::RascunhoDePadrao);
    if !a_aprovar.is_empty() {
        let itens: Vec<String> = a_aprovar
            .iter()
            .map(|p| {
                let exata = if p.natureza == NaturezaDaProposta::Exata {
                    " (exata: aprova junto das outras)"
                } else {
                    ""
                };
                if p.sugeridos.is_empty() {
                    format!("- {}{exata}", p.descricao)
                } else {
                    format!(
                        "- {}{exata} (sugerido por mim: {})",
                        p.descricao,
                        p.sugeridos.join(", ")
                    )
                }
            })
            .collect();
        partes.push(format!("Esperando sua aprovação:\n{}", itens.join("\n")));
    }
    if !rascunhos.is_empty() {
        // Um rascunho não se aprova no celular: a descrição diz só que foi criado.
        partes.push(
            rascunhos
                .iter()
                .map(|p| p.descricao.clone())
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    if comprovante_nao_lido {
        partes.push(
            "Não informei nenhum pagamento: o comprovante não foi lido (protegido por senha, não reconhecido ou sem dados). Mande de novo, mais nítido, ou diga o valor e a data."
                .to_owned(),
        );
    }
    for p in perguntas {
        let opcoes: Vec<String> = p.opcoes.iter().map(|o| format!("- {}", o.rotulo)).collect();
        partes.push(format!("{}\n{}", p.texto, opcoes.join("\n")));
    }
    match parada {
        Parada::Teto => partes.push(format!(
            "Parei após {TETO_DE_CHAMADAS} chamadas de ferramenta (o limite por ordem). O que está acima já foi feito; peça o resto de novo, mais específico."
        )),
        Parada::Falhou => {
            let motivo = match falha {
                Some(ErroDaOrdem::Interrompida) => "a ordem foi interrompida".to_owned(),
                Some(e) => e.to_string(),
                None => "falha do provedor".to_owned(),
            };
            partes.push(format!("Não consegui terminar: {motivo}. O que está acima já foi feito."));
        }
        Parada::Respondeu | Parada::Perguntou => {}
    }
    if partes.is_empty() {
        return if fala_do_modelo.is_empty() {
            "Não entendi o que fazer com essa ordem. Pode escrever de outro jeito?".to_owned()
        } else {
            fala_do_modelo.to_owned()
        };
    }
    partes.join("\n\n")
}
